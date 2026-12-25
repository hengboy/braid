//! Behavior tests for paginated diffs and debounced workspace watching.
//! Traceability: REQ-004/REQ-007 -> AC-007/AC-012.
//! Diffs and file changes are driven only through the public service and port APIs.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use braid_core::ports::{CheckpointRequest, GitWorkspacePort, WorkspaceWatcherPort};
use braid_git::{
    DiffRequest, GitDiffService, GitError, GitWorkspace, GitWorkspaceConfig, WorkspaceFileChange,
    WorkspaceWatcher, WorkspaceWatcherConfig,
};
use braid_protocol::domain::CheckpointKind;
use braid_protocol::error::ErrorCode;
use tokio::sync::Mutex;
use tokio::sync::broadcast::Receiver;
use tokio::time::timeout;

const DEBOUNCE_WAIT: Duration = Duration::from_millis(900);
const EVENT_WAIT: Duration = Duration::from_secs(10);

static WATCHER_SERIAL: Mutex<()> = Mutex::const_new(());

fn nanos() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock after epoch")
        .as_nanos()
}

struct Repo {
    root: PathBuf,
    home: PathBuf,
}

impl Repo {
    fn init(tag: &str) -> Self {
        let base = std::env::temp_dir().join(format!(
            "braid-git-diff-{tag}-{}-{}",
            std::process::id(),
            nanos()
        ));
        let root = base.join("repo");
        let home = base.join("home");
        std::fs::create_dir_all(&root).expect("create repo dir");
        std::fs::create_dir_all(&home).expect("create isolated home");
        let repo = Self { root, home };
        repo.git(&["init", "-q", "-b", "main"]);
        repo.git(&["config", "commit.gpgsign", "false"]);
        repo
    }

    fn git_result_at(&self, dir: &Path, args: &[&str]) -> Output {
        Command::new("git")
            .args([
                "-c",
                "user.name=Braid Test",
                "-c",
                "user.email=test@braid.local",
            ])
            .arg("-C")
            .arg(dir)
            .args(args)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", self.home.join("global.gitconfig"))
            .env("HOME", &self.home)
            .output()
            .expect("spawn git")
    }

    fn git_at(&self, dir: &Path, args: &[&str]) -> Output {
        let out = self.git_result_at(dir, args);
        assert!(
            out.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        out
    }

    fn git(&self, args: &[&str]) -> Output {
        self.git_at(&self.root, args)
    }

    fn write_at(&self, dir: &Path, rel: &str, content: &str) -> PathBuf {
        let path = dir.join(rel);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).expect("create parent dir");
        }
        std::fs::write(&path, content).expect("write file");
        path
    }

    fn commit(&self, message: &str) {
        self.git(&["add", "-A"]);
        self.git(&["commit", "-q", "-m", message]);
    }
}

fn root_for(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "braid-git-diff-roots-{tag}-{}-{}",
        std::process::id(),
        nanos()
    ));
    std::fs::create_dir_all(&dir).expect("create worktrees root");
    dir
}

async fn checkout(repo: &Repo, id: &str, prefix: &str) -> PathBuf {
    let ws = GitWorkspace::new(GitWorkspaceConfig {
        worktrees_root: root_for(&format!("{id}-{prefix}")),
        previous_worktrees_roots: Vec::new(),
    });
    ws.create_worktree(braid_core::ports::WorktreeRequest {
        project_id: format!("project-{id}"),
        repository_root: repo.root.clone(),
        base_branch: Some("main".to_owned()),
        thread_id: format!("{id}-0000-4000-8000-000000000000"),
        workspace_id: id.to_owned(),
    })
    .await
    .expect("create worktree")
    .worktree_path
}

fn diff_request(
    project_root: &Path,
    worktree_path: Option<&Path>,
    limit: Option<u32>,
    cursor: u64,
) -> DiffRequest {
    DiffRequest {
        project_root: project_root.to_path_buf(),
        worktree_path: worktree_path.map(Path::to_path_buf),
        base_ref: None,
        checkpoint_ref: None,
        file_path: None,
        limit,
        cursor,
        include_patches: true,
    }
}

fn assert_diff_error(
    result: Result<braid_protocol::http::PaginatedDiffResponse, GitError>,
    expected: ErrorCode,
) {
    let err = result.unwrap_err();
    assert_eq!(err.code(), expected);
}

fn large_repo(tag: &str, file_count: usize, lines: usize) -> Repo {
    let repo = Repo::init(tag);
    for i in 0..file_count {
        let base: String = (0..lines).map(|n| format!("line {n}\n")).collect();
        repo.write_at(&repo.root, &format!("f{i:02}.txt"), &base);
    }
    repo.commit("base");
    repo
}

fn append_lines(dir: &Path, file_count: usize, lines: usize) {
    for i in 0..file_count {
        let extra: String = (0..lines).map(|n| format!("added {n}\n")).collect();
        let path = dir.join(format!("f{i:02}.txt"));
        let mut content = std::fs::read_to_string(&path).expect("read baseline");
        content.push_str(&extra);
        std::fs::write(&path, content).expect("write expanded file");
    }
}

#[tokio::test]
async fn large_diff_paginates_with_stable_cursors_and_matching_slices() {
    let repo = large_repo("paginate", 12, 1000);
    let wt = checkout(&repo, "ws-page", "paged").await;
    append_lines(&wt, 12, 1000);
    let service = GitDiffService::new();

    let mut pages = Vec::new();
    let mut cursors = Vec::new();
    let mut cursor = 0u64;
    for _ in 0..20 {
        let page = service
            .diff(diff_request(&repo.root, Some(&wt), Some(5), cursor))
            .await
            .expect("diff page");
        let has_more = page.has_more;
        let next = page.next_cursor.clone();
        pages.push(page);
        cursors.push(cursor);
        if !has_more {
            break;
        }
        let next = next.expect("next cursor present while has_more");
        let parsed = next.parse::<u64>().expect("cursor is a numeric offset");
        assert!(parsed > cursor, "cursor advances");
        cursor = parsed;
    }
    assert_eq!(pages.len(), 3, "12 files paginate by five");

    let mut expected: Vec<String> = (0..12).map(|i| format!("f{i:02}.txt")).collect();
    expected.sort();
    let mut seen = Vec::new();
    for (index, page) in pages.iter().enumerate() {
        let slice = &expected[index * 5..std::cmp::min((index + 1) * 5, expected.len())];
        let mut actual: Vec<String> = page.files.iter().map(|f| f.path.clone()).collect();
        actual.sort();
        assert_eq!(&actual, slice, "page file list matches the requested slice");
        assert_eq!(page.patches.len(), page.files.len(), "one patch per file");
        for patch in &page.patches {
            assert!(slice.contains(&patch.path), "patch belongs to the page");
            assert!(patch.patch.contains('+'), "patch carries added lines");
        }
        seen.extend(actual);
    }
    assert_eq!(seen, expected, "every file appears exactly once");
    let changed_lines: u32 = pages
        .iter()
        .flat_map(|page| &page.files)
        .map(|file| file.additions + file.deletions)
        .sum();
    assert!(changed_lines > 10_000, "diff covers more than 10,000 lines");

    let replay = service
        .diff(diff_request(&repo.root, Some(&wt), Some(5), cursors[1]))
        .await
        .expect("replayed page");
    assert_eq!(replay.files, pages[1].files, "cursor is stable");
    assert_eq!(replay.patches, pages[1].patches, "patches are stable");
}

#[tokio::test]
async fn unlimited_diff_returns_every_file_without_a_hundred_file_cap() {
    let repo = large_repo("unlimited", 130, 1);
    let wt = checkout(&repo, "ws-unlimited", "unlimited").await;
    append_lines(&wt, 130, 1);
    let service = GitDiffService::new();

    let mut whole_request = diff_request(&repo.root, Some(&wt), None, 0);
    whole_request.include_patches = false;
    let page = service.diff(whole_request).await.expect("whole diff");
    assert_eq!(page.files.len(), 130, "no file is dropped past one hundred");
    assert_eq!(page.total_files, Some(130));
    assert!(!page.has_more, "a whole diff carries no continuation");
    assert!(page.next_cursor.is_none());

    let mut explicit_page = diff_request(&repo.root, Some(&wt), Some(100), 0);
    explicit_page.include_patches = false;
    let first = service.diff(explicit_page).await.expect("explicit page");
    assert_eq!(first.files.len(), 100, "an explicit limit still pages");
    assert!(first.has_more);
    assert_eq!(first.next_cursor.as_deref(), Some("100"));

    let mut oversized = diff_request(&repo.root, Some(&wt), Some(1000), 0);
    oversized.include_patches = false;
    let whole = service.diff(oversized).await.expect("oversized limit");
    assert_eq!(
        whole.files.len(),
        130,
        "an oversized explicit limit is not clamped"
    );
}

#[tokio::test]
async fn diff_totals_cover_the_whole_diff_on_every_page() {
    let repo = large_repo("totals", 12, 1000);
    let wt = checkout(&repo, "ws-totals", "totals").await;
    append_lines(&wt, 12, 1000);
    let service = GitDiffService::new();

    let first = service
        .diff(diff_request(&repo.root, Some(&wt), Some(5), 0))
        .await
        .expect("first page");
    let second = service
        .diff(diff_request(&repo.root, Some(&wt), Some(5), 5))
        .await
        .expect("second page");

    for page in [&first, &second] {
        assert_eq!(page.files.len(), 5, "each page still holds only five files");
        assert_eq!(
            page.total_files,
            Some(12),
            "total files cover the whole diff"
        );
        assert_eq!(
            page.total_additions,
            Some(12_000),
            "total additions cover the whole diff"
        );
        assert_eq!(
            page.total_deletions,
            Some(0),
            "total deletions cover the whole diff"
        );
    }
    assert_eq!(first.next_cursor.as_deref(), Some("5"));
}

#[tokio::test]
async fn summary_only_diff_skips_patches_and_keeps_whole_diff_totals() {
    let repo = large_repo("summary", 12, 1000);
    let wt = checkout(&repo, "ws-summary", "summary").await;
    append_lines(&wt, 12, 2);
    repo.write_at(&wt, "fresh.txt", "alpha\nbeta\n");
    let mut request = diff_request(&repo.root, Some(&wt), Some(5), 0);
    request.include_patches = false;

    let page = GitDiffService::new()
        .diff(request)
        .await
        .expect("summary page");

    assert!(page.patches.is_empty(), "a summary read renders no patch");
    assert_eq!(page.files.len(), 5, "the page still carries file summaries");
    assert_eq!(page.files[0].additions, 2);
    assert_eq!(page.total_files, Some(13));
    assert_eq!(page.total_additions, Some(26));
}

#[tokio::test]
async fn checkpoint_summary_only_diff_skips_patches() {
    let repo = Repo::init("cp-summary");
    repo.write_at(&repo.root, "f.txt", "base\n");
    repo.commit("base");
    let ws = GitWorkspace::new(GitWorkspaceConfig {
        worktrees_root: root_for("cp-summary"),
        previous_worktrees_roots: Vec::new(),
    });
    let wt = ws
        .create_worktree(braid_core::ports::WorktreeRequest {
            project_id: "project-ws-cp-summary".to_owned(),
            repository_root: repo.root.clone(),
            base_branch: Some("main".to_owned()),
            thread_id: "wscpsummary-0000-4000-8000-000000000000".to_owned(),
            workspace_id: "ws-cp-summary".to_owned(),
        })
        .await
        .expect("create worktree")
        .worktree_path;
    repo.write_at(&wt, "f.txt", "checkpointed\n");
    ws.create_checkpoint(CheckpointRequest {
        project_id: "project-ws-cp-summary".to_owned(),
        thread_id: "thread-cp-summary".to_owned(),
        checkpoint_id: "cp-summary".to_owned(),
        worktree_path: wt.clone(),
        kind: CheckpointKind::Turn,
        max_file_bytes: 10 * 1024 * 1024,
        max_untracked: 5000,
    })
    .await
    .expect("checkpoint succeeds");

    let mut request = diff_request(&repo.root, None, None, 0);
    request.checkpoint_ref = Some("cp-summary".to_owned());
    request.include_patches = false;

    let page = GitDiffService::new()
        .diff(request)
        .await
        .expect("checkpoint summary page");

    assert!(page.patches.is_empty());
    assert_eq!(page.total_files, Some(1));
    assert_eq!(page.total_additions, Some(1));
}

#[tokio::test]
async fn diff_totals_count_untracked_and_deleted_files() {
    let repo = large_repo("totals-mixed", 3, 1000);
    let wt = checkout(&repo, "ws-totals-mixed", "mixed").await;
    std::fs::remove_file(wt.join("f01.txt")).expect("delete a tracked file");
    repo.write_at(&wt, "fresh.txt", "alpha\nbeta\ngamma\n");

    let page = GitDiffService::new()
        .diff(diff_request(&repo.root, Some(&wt), None, 0))
        .await
        .expect("mixed diff");

    assert_eq!(page.files.len(), 2, "one deletion plus one untracked file");
    assert_eq!(page.total_files, Some(2));
    assert_eq!(
        page.total_additions,
        Some(3),
        "an untracked file contributes its line count"
    );
    assert_eq!(
        page.total_deletions,
        Some(1000),
        "a deleted file contributes one file with its deletion count"
    );
}

#[tokio::test]
async fn live_diff_rejects_a_merge_in_progress_and_recovers_after_abort() {
    let repo = Repo::init("merge-in-progress");
    repo.write_at(&repo.root, "keep.txt", "base keep\n");
    repo.write_at(&repo.root, "remove.txt", "base remove\n");
    repo.commit("base");

    repo.git(&["checkout", "-q", "-b", "feature"]);
    repo.write_at(&repo.root, "keep.txt", "feature keep\n");
    std::fs::remove_file(repo.root.join("remove.txt")).expect("delete tracked file on feature");
    repo.commit("feature changes");

    repo.git(&["checkout", "-q", "main"]);
    repo.git(&["merge", "--no-ff", "--no-commit", "feature"]);
    assert!(
        repo.root.join(".git/MERGE_HEAD").exists(),
        "merge is paused before committing"
    );

    let service = GitDiffService::new();
    let mut request = diff_request(&repo.root, Some(&repo.root), None, 0);
    request.include_patches = false;
    let result = service.diff(request).await;
    assert_diff_error(result, ErrorCode::InvalidState);

    repo.git(&["merge", "--abort"]);
    let page = service
        .diff(diff_request(&repo.root, Some(&repo.root), None, 0))
        .await
        .expect("live diff after merge abort");
    assert_eq!(page.total_files, Some(0));
    assert!(page.files.is_empty());
}

#[tokio::test]
async fn file_path_restricts_the_diff_to_one_file() {
    let repo = large_repo("onefile", 3, 1000);
    let wt = checkout(&repo, "ws-onefile", "onefile").await;
    append_lines(&wt, 3, 1000);
    let service = GitDiffService::new();
    let mut req = diff_request(&repo.root, Some(&wt), None, 0);
    req.file_path = Some("f01.txt".to_owned());

    let page = service.diff(req).await.expect("single-file diff");
    assert_eq!(page.files.len(), 1, "only one file summary");
    assert_eq!(page.files[0].path, "f01.txt");
    assert_eq!(page.patches.len(), 1);
    assert_eq!(page.patches[0].path, "f01.txt");
}

#[tokio::test]
async fn diff_rejects_injection_values() {
    let repo = large_repo("diff-validation", 1, 10);
    let wt = checkout(&repo, "ws-diff-validation", "dv").await;
    let service = GitDiffService::new();

    for bad in ["-bad.txt", "../secret.txt", "/etc/passwd"] {
        let mut req = diff_request(&repo.root, Some(&wt), Some(10), 0);
        req.file_path = Some(bad.to_owned());
        assert_diff_error(service.diff(req).await, ErrorCode::ValidationFailed);
    }
    for bad in ["", "-main", "bad\nref"] {
        let mut req = diff_request(&repo.root, Some(&wt), Some(10), 0);
        req.base_ref = Some(bad.to_owned());
        assert_diff_error(service.diff(req).await, ErrorCode::ValidationFailed);
    }
    let mut req = diff_request(&repo.root, Some(&wt), Some(10), 0);
    req.base_ref = Some("main".to_owned());
    req.checkpoint_ref = Some("cp-1".to_owned());
    assert_diff_error(service.diff(req).await, ErrorCode::ValidationFailed);
}

#[tokio::test]
async fn checkpoint_diff_survives_worktree_removal() {
    let repo = Repo::init("cp-diff");
    repo.write_at(&repo.root, "f.txt", "base\n");
    repo.commit("base");
    let ws = GitWorkspace::new(GitWorkspaceConfig {
        worktrees_root: root_for("cp-diff"),
        previous_worktrees_roots: Vec::new(),
    });
    let wt = ws
        .create_worktree(braid_core::ports::WorktreeRequest {
            project_id: "project-ws-cp-diff".to_owned(),
            repository_root: repo.root.clone(),
            base_branch: Some("main".to_owned()),
            thread_id: "wscpdiff-0000-4000-8000-000000000000".to_owned(),
            workspace_id: "ws-cp-diff".to_owned(),
        })
        .await
        .expect("create worktree")
        .worktree_path;
    repo.write_at(&wt, "f.txt", "checkpointed\n");
    let snapshot = ws
        .create_checkpoint(CheckpointRequest {
            project_id: "project-ws-cp-diff".to_owned(),
            thread_id: "thread-cp-diff".to_owned(),
            checkpoint_id: "cp-historical".to_owned(),
            worktree_path: wt.clone(),
            kind: CheckpointKind::Turn,
            max_file_bytes: 10 * 1024 * 1024,
            max_untracked: 5000,
        })
        .await
        .expect("checkpoint succeeds");
    ws.remove_worktree("project-ws-cp-diff", &wt, true)
        .await
        .expect("remove worktree");
    assert!(!wt.exists(), "worktree directory is gone");
    assert!(
        repo.git_result_at(&repo.root, &["show-ref", "--verify", &snapshot.git_ref])
            .status
            .success(),
        "shared project ref remains"
    );

    let mut req = diff_request(&repo.root, None, None, 0);
    req.checkpoint_ref = Some("cp-historical".to_owned());
    let page = GitDiffService::new()
        .diff(req)
        .await
        .expect("historical checkpoint diff resolves");
    assert!(!page.patches.is_empty(), "historical patch is returned");
    assert!(
        page.patches
            .iter()
            .any(|p| p.patch.contains("+checkpointed")),
        "checkpointed content is visible"
    );
}

async fn expect_change(
    rx: &mut Receiver<WorkspaceFileChange>,
    workspace_id: &str,
) -> WorkspaceFileChange {
    let event = timeout(EVENT_WAIT, rx.recv())
        .await
        .expect("timely file change")
        .expect("watcher channel stays open");
    assert_eq!(
        event.workspace_id, workspace_id,
        "event names the workspace"
    );
    event
}

async fn expect_silence(rx: &mut Receiver<WorkspaceFileChange>, workspace_id: &str) {
    let deadline = tokio::time::Instant::now() + DEBOUNCE_WAIT;
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            break;
        }
        match timeout(remaining, rx.recv()).await {
            Err(_) => break,
            Ok(Ok(event)) => {
                if event.workspace_id == workspace_id {
                    panic!("workspace {workspace_id} must stay silent, got {event:?}");
                }
            }
            Ok(Err(err)) => {
                panic!("workspace {workspace_id} must stay silent, recv failed: {err}")
            }
        }
    }
}

fn touch_src(repo: &Repo, name: &str) {
    repo.write_at(&repo.root, &format!("src/{name}.txt"), "change\n");
}

#[tokio::test]
async fn watcher_evicts_lru_protects_touched_and_stops_on_unwatch() {
    let _guard = WATCHER_SERIAL.lock().await;
    let first = Repo::init("watch-1");
    let second = Repo::init("watch-2");
    let third = Repo::init("watch-3");
    for repo in [&first, &second, &third] {
        std::fs::create_dir_all(repo.root.join("src")).expect("create src dir");
    }
    let watcher = WorkspaceWatcher::new(WorkspaceWatcherConfig { max_watchers: 2 });
    let mut rx = watcher.subscribe();

    watcher.watch("ws-1", &first.root).await.expect("watch 1");
    watcher.watch("ws-2", &second.root).await.expect("watch 2");
    watcher.touch("ws-1").await.expect("touch protects 1");
    watcher
        .watch("ws-3", &third.root)
        .await
        .expect("watch 3 evicts 2");

    touch_src(&first, "a");
    expect_change(&mut rx, "ws-1").await;
    touch_src(&second, "a");
    expect_silence(&mut rx, "ws-2").await;
    touch_src(&third, "a");
    expect_change(&mut rx, "ws-3").await;

    watcher.unwatch("ws-1").await.expect("unwatch 1");
    touch_src(&first, "b");
    expect_silence(&mut rx, "ws-1").await;

    watcher
        .watch("ws-2", &second.root)
        .await
        .expect("re-watch 2");
    touch_src(&second, "b");
    expect_change(&mut rx, "ws-2").await;
}

async fn settle_transient_duplicates(rx: &mut Receiver<WorkspaceFileChange>, workspace_id: &str) {
    // The debouncer is per path and macOS may deliver a single write's notifications in more than
    // one batch; drain duplicates from the write just observed until the debounce window is quiet,
    // so the following silence assertion observes only the new write.
    while let Ok(Ok(event)) = timeout(Duration::from_millis(400), rx.recv()).await {
        assert_eq!(
            event.workspace_id, workspace_id,
            "settling one burst must not carry another workspace's event"
        );
    }
}

#[tokio::test]
async fn watcher_repeated_watch_attaches_once_and_keeps_lru_bound() {
    let _guard = WATCHER_SERIAL.lock().await;
    let first = Repo::init("watch-repeat-1");
    let second = Repo::init("watch-repeat-2");
    let third = Repo::init("watch-repeat-3");
    let decoy = Repo::init("watch-repeat-decoy");
    for repo in [&first, &second, &third, &decoy] {
        std::fs::create_dir_all(repo.root.join("src")).expect("create src dir");
    }
    let watcher = WorkspaceWatcher::new(WorkspaceWatcherConfig { max_watchers: 2 });
    let mut rx = watcher.subscribe();

    watcher.watch("ws-1", &first.root).await.expect("watch 1");
    watcher.watch("ws-2", &second.root).await.expect("watch 2");
    for _ in 0..10 {
        watcher
            .watch("ws-1", &decoy.root)
            .await
            .expect("repeated watch only touches recency");
    }

    // The repeated calls leave the original checkout watched and never attach the decoy path.
    touch_src(&first, "a");
    expect_change(&mut rx, "ws-1").await;
    settle_transient_duplicates(&mut rx, "ws-1").await;
    touch_src(&decoy, "a");
    expect_silence(&mut rx, "ws-1").await;

    // The repeated watch refreshed ws-1 recency, so attaching ws-3 evicts ws-2.
    watcher
        .watch("ws-3", &third.root)
        .await
        .expect("watch 3 evicts 2");
    touch_src(&first, "b");
    expect_change(&mut rx, "ws-1").await;
    touch_src(&third, "b");
    expect_change(&mut rx, "ws-3").await;
    touch_src(&second, "b");
    expect_silence(&mut rx, "ws-2").await;
}

#[tokio::test]
async fn watcher_debounces_src_and_ignores_git_internals() {
    let _guard = WATCHER_SERIAL.lock().await;
    let repo = Repo::init("watch-filter");
    std::fs::create_dir_all(repo.root.join("src")).expect("create src dir");
    let watcher = WorkspaceWatcher::new(WorkspaceWatcherConfig { max_watchers: 2 });
    let mut rx = watcher.subscribe();
    watcher
        .watch("ws-filter", &repo.root)
        .await
        .expect("watch filtered repo");

    repo.write_at(&repo.root, ".git/objects/artifact.txt", "noise\n");
    expect_silence(&mut rx, "ws-filter").await;

    // A tracked build directory is a real diff change, so writing there must notify.
    repo.write_at(&repo.root, "dist/artifact.txt", "built\n");
    let built = expect_change(&mut rx, "ws-filter").await;
    assert!(
        !built.git_metadata,
        "a tracked build directory is a content change, not Git metadata"
    );

    // A single write burst may emit more than one transient event because the debouncer works per
    // path; what matters is that src changes emit while Git internals stay silent.
    repo.write_at(&repo.root, "src/one.txt", "one\n");
    repo.write_at(&repo.root, "src/two.txt", "two\n");
    let src = expect_change(&mut rx, "ws-filter").await;
    assert!(
        !src.git_metadata,
        "a src change is a content change, not Git metadata"
    );
}

#[tokio::test]
async fn watcher_reports_a_commit_made_inside_an_isolated_worktree() {
    let _guard = WATCHER_SERIAL.lock().await;
    let repo = large_repo("watch-worktree-commit", 1, 1);
    let wt = checkout(&repo, "ws-wt-commit", "committed").await;
    // Stage before the watch attaches, so the only remaining writes are the commit's own updates
    // to the worktree's Git directory under the main repository.
    repo.write_at(&wt, "f00.txt", "committed change\n");
    repo.git_at(&wt, &["add", "-A"]);

    let watcher = WorkspaceWatcher::new(WorkspaceWatcherConfig { max_watchers: 2 });
    let mut rx = watcher.subscribe();
    watcher
        .watch("ws-wt-commit", &wt)
        .await
        .expect("watch worktree");
    expect_silence(&mut rx, "ws-wt-commit").await;

    repo.git_at(&wt, &["commit", "-q", "-m", "commit inside the worktree"]);

    // The commit leaves the checkout's files untouched, so only the Git directory informs the
    // host that the checkout's diff is now empty.
    let commit = expect_change(&mut rx, "ws-wt-commit").await;
    assert!(
        commit.git_metadata,
        "a commit writes Git metadata under the main repository"
    );
    let page = GitDiffService::new()
        .diff(diff_request(&repo.root, Some(&wt), None, 0))
        .await
        .expect("diff the worktree");
    assert_eq!(
        page.total_files,
        Some(0),
        "the commit left no uncommitted file"
    );
}

#[tokio::test]
async fn watcher_attach_to_an_existing_tree_emits_nothing() {
    let _guard = WATCHER_SERIAL.lock().await;
    let repo = Repo::init("watch-attach");
    repo.write_at(&repo.root, "src/existing.txt", "existing\n");
    repo.write_at(&repo.root, "docs/readme.md", "readme\n");

    let watcher = WorkspaceWatcher::new(WorkspaceWatcherConfig { max_watchers: 2 });
    let mut rx = watcher.subscribe();
    watcher
        .watch("ws-attach", &repo.root)
        .await
        .expect("watch existing tree");

    expect_silence(&mut rx, "ws-attach").await;

    repo.write_at(&repo.root, "src/new.txt", "new\n");
    expect_change(&mut rx, "ws-attach").await;
}

const SUB_PATH: &str = "deps/sub";
const RECURSIVE_TOP: &str = "backend/isp-top";
const RECURSIVE_NESTED: &str = "backend/isp-top/deep/nested";

/// Superproject with one initialized absorbed submodule whose base holds four files.
fn super_with_submodule(tag: &str) -> Repo {
    let superproject = Repo::init(tag);
    superproject.write_at(&superproject.root, "top.txt", "base\n");
    superproject.commit("base");
    let origin = Repo::init(&format!("{tag}-origin"));
    for name in ["a.txt", "b.txt", "c.txt", "d.txt"] {
        origin.write_at(&origin.root, name, &format!("base {name}\n"));
    }
    origin.commit("base");
    superproject.git(&[
        "-c",
        "protocol.file.allow=always",
        "submodule",
        "add",
        "-q",
        origin.root.to_str().expect("utf8 origin path"),
        SUB_PATH,
    ]);
    superproject.git_at(
        &superproject.root.join(SUB_PATH),
        &["config", "commit.gpgsign", "false"],
    );
    superproject.commit("add submodule");
    superproject
}

/// Superproject whose submodule itself contains an initialized nested submodule.
fn super_with_recursive_submodule(tag: &str) -> Repo {
    let nested_origin = Repo::init(&format!("{tag}-nested-origin"));
    nested_origin.write_at(&nested_origin.root, "n.txt", "nested\n");
    nested_origin.commit("nested base");
    let top_origin = Repo::init(&format!("{tag}-top-origin"));
    top_origin.write_at(&top_origin.root, "t.txt", "top\n");
    top_origin.commit("top base");
    top_origin.git(&[
        "-c",
        "protocol.file.allow=always",
        "submodule",
        "add",
        "-q",
        nested_origin
            .root
            .to_str()
            .expect("utf8 nested origin path"),
        "deep/nested",
    ]);
    top_origin.git_at(
        &top_origin.root.join("deep/nested"),
        &["config", "commit.gpgsign", "false"],
    );
    top_origin.commit("add nested");
    let superproject = Repo::init(tag);
    superproject.write_at(&superproject.root, "top.txt", "base\n");
    superproject.commit("base");
    superproject.git(&[
        "-c",
        "protocol.file.allow=always",
        "submodule",
        "add",
        "-q",
        top_origin.root.to_str().expect("utf8 top origin path"),
        RECURSIVE_TOP,
    ]);
    superproject.git_at(
        &superproject.root.join(RECURSIVE_TOP),
        &["config", "commit.gpgsign", "false"],
    );
    superproject.commit("add top");
    superproject.git(&[
        "-c",
        "protocol.file.allow=always",
        "submodule",
        "update",
        "--init",
        "--recursive",
    ]);
    superproject
}

#[tokio::test]
async fn live_diff_aggregates_submodule_changes_and_skips_parent_gitlink() {
    let repo = super_with_submodule("sub-aggregate");
    let wt = checkout(&repo, "ws-sub-aggregate", "aggregate").await;
    let sub_wt = wt.join(SUB_PATH);

    // Committed submodule work ahead of the parent HEAD gitlink.
    repo.write_at(&sub_wt, "a.txt", "one\ntwo\n");
    repo.git_at(&sub_wt, &["add", "-A"]);
    repo.git_at(&sub_wt, &["commit", "-q", "-m", "advance submodule"]);
    // Uncommitted tracked change.
    repo.write_at(&sub_wt, "b.txt", "changed\n");
    // Untracked submodule file.
    repo.write_at(&sub_wt, "new.txt", "alpha\nbeta\ngamma\n");
    // Root file still reported alongside submodule files.
    repo.write_at(&wt, "top.txt", "root change\n");

    let page = GitDiffService::new()
        .diff(diff_request(&repo.root, Some(&wt), None, 0))
        .await
        .expect("aggregated diff");

    let paths: Vec<&str> = page.files.iter().map(|f| f.path.as_str()).collect();
    assert_eq!(
        paths,
        vec![
            "deps/sub/a.txt",
            "deps/sub/b.txt",
            "deps/sub/new.txt",
            "top.txt",
        ]
    );
    assert!(
        !paths.contains(&SUB_PATH),
        "recursed submodule gitlink entry is not double-counted"
    );
    let by_path = |path: &str| {
        page.files
            .iter()
            .find(|file| file.path == path)
            .expect("file present")
    };
    let committed = by_path("deps/sub/a.txt");
    assert_eq!((committed.additions, committed.deletions), (2, 1));
    let tracked = by_path("deps/sub/b.txt");
    assert_eq!((tracked.additions, tracked.deletions), (1, 1));
    let untracked = by_path("deps/sub/new.txt");
    assert_eq!((untracked.additions, untracked.deletions), (3, 0));
    assert_eq!(page.total_files, Some(4));
    assert_eq!(page.total_additions, Some(7));
    assert_eq!(page.total_deletions, Some(3));
}

#[tokio::test]
async fn live_diff_renders_prefixed_submodule_patches() {
    let repo = super_with_submodule("sub-patch");
    let wt = checkout(&repo, "ws-sub-patch", "patch").await;
    let sub_wt = wt.join(SUB_PATH);
    repo.write_at(&sub_wt, "a.txt", "changed line\n");
    repo.write_at(&sub_wt, "new.txt", "fresh\nfile\n");

    let page = GitDiffService::new()
        .diff(diff_request(&repo.root, Some(&wt), None, 0))
        .await
        .expect("diff with patches");

    assert_eq!(page.patches.len(), page.files.len());
    let tracked = page
        .patches
        .iter()
        .find(|patch| patch.path == "deps/sub/a.txt")
        .expect("tracked submodule patch");
    assert!(
        tracked
            .patch
            .contains("diff --git a/deps/sub/a.txt b/deps/sub/a.txt"),
        "tracked patch uses the prefixed display path: {}",
        tracked.patch
    );
    assert!(tracked.patch.contains("-base a.txt"));
    assert!(tracked.patch.contains("+changed line"));

    let untracked = page
        .patches
        .iter()
        .find(|patch| patch.path == "deps/sub/new.txt")
        .expect("untracked submodule patch");
    assert!(
        untracked
            .patch
            .contains("diff --git a/deps/sub/new.txt b/deps/sub/new.txt"),
        "untracked patch uses the prefixed display path: {}",
        untracked.patch
    );
    assert!(untracked.patch.contains("+fresh"));
    assert!(untracked.patch.contains("+file"));
}

#[tokio::test]
async fn live_diff_paginates_and_filters_aggregated_submodule_files() {
    let repo = super_with_submodule("sub-page");
    let wt = checkout(&repo, "ws-sub-page", "page").await;
    let sub_wt = wt.join(SUB_PATH);
    for name in ["a.txt", "b.txt", "c.txt"] {
        repo.write_at(&sub_wt, name, "changed\n");
    }
    repo.write_at(&sub_wt, "new.txt", "fresh\n");
    let service = GitDiffService::new();

    let mut first_request = diff_request(&repo.root, Some(&wt), Some(2), 0);
    first_request.include_patches = false;
    let first = service.diff(first_request).await.expect("first page");
    assert_eq!(
        first
            .files
            .iter()
            .map(|file| file.path.as_str())
            .collect::<Vec<_>>(),
        vec!["deps/sub/a.txt", "deps/sub/b.txt"]
    );
    assert!(
        first.patches.is_empty(),
        "include_patches=false skips submodule patches"
    );
    assert_eq!(first.total_files, Some(4));
    assert_eq!(first.total_additions, Some(4));
    assert_eq!(first.total_deletions, Some(3));
    assert!(first.has_more);
    assert_eq!(first.next_cursor.as_deref(), Some("2"));

    let mut second_request = diff_request(&repo.root, Some(&wt), Some(2), 2);
    second_request.include_patches = false;
    let second = service.diff(second_request).await.expect("second page");
    assert_eq!(
        second
            .files
            .iter()
            .map(|file| file.path.as_str())
            .collect::<Vec<_>>(),
        vec!["deps/sub/c.txt", "deps/sub/new.txt"]
    );
    assert!(!second.has_more);
    assert!(second.next_cursor.is_none());
    assert_eq!(second.total_files, Some(4));
    assert_eq!(second.total_additions, Some(4));
    assert_eq!(second.total_deletions, Some(3));

    let mut filtered_request = diff_request(&repo.root, Some(&wt), None, 0);
    filtered_request.file_path = Some("deps/sub/b.txt".to_owned());
    let filtered = service.diff(filtered_request).await.expect("filtered diff");
    assert_eq!(
        filtered
            .files
            .iter()
            .map(|file| file.path.as_str())
            .collect::<Vec<_>>(),
        vec!["deps/sub/b.txt"]
    );
    assert_eq!(filtered.files[0].additions, 1);
    assert_eq!(filtered.files[0].deletions, 1);
    assert_eq!(filtered.patches.len(), 1);
    assert!(
        filtered.patches[0]
            .patch
            .contains("diff --git a/deps/sub/b.txt b/deps/sub/b.txt")
    );
}

#[tokio::test]
async fn live_diff_keeps_parent_entry_for_missing_submodule_worktree() {
    let repo = super_with_submodule("sub-missing");
    let wt = checkout(&repo, "ws-sub-missing", "missing").await;
    let sub_wt = wt.join(SUB_PATH);
    repo.write_at(&sub_wt, "a.txt", "advanced\n");
    repo.git_at(&sub_wt, &["add", "-A"]);
    repo.git_at(&sub_wt, &["commit", "-q", "-m", "advance submodule"]);
    std::fs::remove_dir_all(&sub_wt).expect("remove submodule worktree dir");

    let page = GitDiffService::new()
        .diff(diff_request(&repo.root, Some(&wt), None, 0))
        .await
        .expect("diff with missing submodule worktree");
    let paths: Vec<&str> = page.files.iter().map(|file| file.path.as_str()).collect();
    assert_eq!(paths, vec![SUB_PATH], "parent gitlink entry remains");
    assert_eq!(page.patches.len(), 1);
    assert_eq!(page.patches[0].path, SUB_PATH);
    assert!(
        !paths
            .iter()
            .any(|path| path.starts_with(&format!("{SUB_PATH}/"))),
        "missing submodule worktree is not expanded"
    );
}

#[tokio::test]
async fn live_diff_keeps_parent_entry_for_foreign_submodule_checkout() {
    let repo = super_with_submodule("sub-foreign");
    let wt = checkout(&repo, "ws-sub-foreign", "foreign").await;
    let sub_wt = wt.join(SUB_PATH);
    std::fs::remove_dir_all(&sub_wt).expect("remove linked submodule worktree");
    repo.git_at(
        &wt,
        &[
            "clone",
            "-q",
            repo.root.join(SUB_PATH).to_str().expect("utf8 sub path"),
            SUB_PATH,
        ],
    );
    repo.git_at(&sub_wt, &["config", "commit.gpgsign", "false"]);
    repo.write_at(&sub_wt, "a.txt", "foreign change\n");
    repo.git_at(&sub_wt, &["add", "-A"]);
    repo.git_at(&sub_wt, &["commit", "-q", "-m", "foreign commit"]);

    let page = GitDiffService::new()
        .diff(diff_request(&repo.root, Some(&wt), None, 0))
        .await
        .expect("diff with foreign submodule checkout");
    let paths: Vec<&str> = page.files.iter().map(|file| file.path.as_str()).collect();
    assert_eq!(paths, vec![SUB_PATH], "parent gitlink entry remains");
    assert!(
        !paths.iter().any(|path| path.starts_with("deps/sub/")),
        "foreign checkout is not expanded"
    );
}

#[tokio::test]
async fn live_diff_recurses_nested_submodules_with_full_display_paths() {
    let repo = super_with_recursive_submodule("sub-recursive");
    let wt = checkout(&repo, "ws-sub-recursive", "recursive").await;
    let nested_wt = wt.join(RECURSIVE_NESTED);
    repo.write_at(&nested_wt, "n.txt", "nested change\n");
    repo.git_at(&nested_wt, &["add", "-A"]);
    repo.git_at(&nested_wt, &["commit", "-q", "-m", "advance nested"]);

    let page = GitDiffService::new()
        .diff(diff_request(&repo.root, Some(&wt), None, 0))
        .await
        .expect("nested diff");
    let paths: Vec<&str> = page.files.iter().map(|file| file.path.as_str()).collect();
    assert_eq!(paths, vec!["backend/isp-top/deep/nested/n.txt"]);
    assert_eq!(page.total_files, Some(1));
    assert_eq!(page.total_additions, Some(1));
    assert_eq!(page.total_deletions, Some(1));
    assert_eq!(page.patches.len(), 1);
    assert!(
        page.patches[0].patch.contains(
            "diff --git a/backend/isp-top/deep/nested/n.txt b/backend/isp-top/deep/nested/n.txt"
        ),
        "nested patch uses the full display path: {}",
        page.patches[0].patch
    );
}

#[tokio::test]
async fn live_diff_rejects_a_merge_in_progress_in_a_submodule_and_recovers_after_abort() {
    let repo = super_with_submodule("sub-merge-progress");
    let wt = checkout(&repo, "ws-sub-merge-progress", "merge").await;
    let sub_wt = wt.join(SUB_PATH);
    let git_text = |args: &[&str]| {
        String::from_utf8(repo.git_at(&sub_wt, args).stdout)
            .expect("utf8 git output")
            .trim()
            .to_owned()
    };
    let base_branch = git_text(&["symbolic-ref", "--short", "HEAD"]);

    repo.git_at(&sub_wt, &["checkout", "-q", "-b", "feature"]);
    repo.write_at(&sub_wt, "a.txt", "feature sub line\n");
    repo.git_at(&sub_wt, &["add", "-A"]);
    repo.git_at(&sub_wt, &["commit", "-q", "-m", "feature sub change"]);

    repo.git_at(&sub_wt, &["checkout", "-q", &base_branch]);
    repo.write_at(&sub_wt, "a.txt", "base sub line\n");
    repo.git_at(&sub_wt, &["add", "-A"]);
    repo.git_at(&sub_wt, &["commit", "-q", "-m", "base sub change"]);

    // Leave the conflicting merge paused before its commit inside the linked submodule worktree.
    let merge = repo.git_result_at(&sub_wt, &["merge", "--no-commit", "--no-ff", "feature"]);
    assert!(
        !merge.status.success(),
        "fixture merge should conflict: {}",
        String::from_utf8_lossy(&merge.stderr)
    );
    let git_dir = git_text(&["rev-parse", "--path-format=absolute", "--git-dir"]);
    assert!(
        Path::new(&git_dir).join("MERGE_HEAD").exists(),
        "submodule merge is paused before committing"
    );

    let service = GitDiffService::new();
    let mut request = diff_request(&repo.root, Some(&wt), None, 0);
    request.include_patches = false;
    let result = service.diff(request).await;
    assert_diff_error(result, ErrorCode::InvalidState);

    repo.git_at(&sub_wt, &["merge", "--abort"]);
    let page = service
        .diff(diff_request(&repo.root, Some(&wt), None, 0))
        .await
        .expect("live diff after submodule merge abort");
    let paths: Vec<&str> = page.files.iter().map(|file| file.path.as_str()).collect();
    assert_eq!(paths, vec!["deps/sub/a.txt"]);
    assert_eq!(page.total_files, Some(1));
    assert_eq!(page.total_additions, Some(1));
    assert_eq!(page.total_deletions, Some(1));
    assert_eq!(page.patches.len(), 1);
    let patch = &page.patches[0].patch;
    assert!(patch.contains("diff --git a/deps/sub/a.txt b/deps/sub/a.txt"));
    assert!(patch.contains("-base a.txt"));
    assert!(patch.contains("+base sub line"));
    assert!(!patch.contains("<<<<<<<") && !patch.contains(">>>>>>>"));
    let content = std::fs::read_to_string(sub_wt.join("a.txt")).expect("read submodule file");
    assert!(
        !content.contains("<<<<<<<") && !content.contains(">>>>>>>"),
        "no conflict markers remain after abort: {content}"
    );
}
