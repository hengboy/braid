#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    // A Finder-launched or Electron-spawned binary inherits a minimal `PATH`; adopt the login
    // shell's directories before any thread exists, so the environment replacement is sound and
    // provider discovery sees the operator's CLIs.
    braid_desktop_host::shell_path::apply_login_shell_path();
    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(error) => {
            eprintln!("failed to build the desktop host runtime: {error}");
            std::process::exit(1);
        }
    };
    if let Err(error) = runtime.block_on(braid_desktop_host::run()) {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
