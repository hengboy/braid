import type {
  BrowserApproval,
  BrowserApprovalActionKind,
  BrowserApprovalStatus,
} from "@braid/protocol-ts";
import {
  ArrowRight,
  ChevronRight,
  Download,
  FileUp,
  Globe,
  ShieldAlert,
  ShieldCheck,
  Upload,
} from "lucide-react";
import { Badge, type BadgeTone } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardHeader, CardTitle } from "@/components/ui/card";
import { Spinner } from "@/components/ui/spinner";

/** Decision returned by the browser approval card. */
export type BrowserApprovalDecision = "once" | "deny" | "session";

export type BrowserApprovalCardProps = {
  approval: BrowserApproval;
  onDecide: (decision: BrowserApprovalDecision) => void | Promise<void>;
  busy?: boolean;
  error?: string | null;
  onOpenBrowser?: () => void;
};

type SummaryRecord = Record<string, unknown>;

type FileDetail = {
  name: string;
  mime?: string;
  sizeBytes?: number;
  path?: string;
};

type ActionMeta = {
  label: string;
  description: string;
  tone: BadgeTone;
  risks: string[];
};

const ACTION_META: Record<BrowserApprovalActionKind, ActionMeta> = {
  upload_file: {
    label: "文件上传",
    description: "Agent 请求将沙箱暂存文件提交到网页表单。",
    tone: "warning",
    risks: ["数据外发", "上传沙箱"],
  },
  download_file: {
    label: "文件下载",
    description: "Agent 请求将文件下载到隔离目录，不会自动执行。",
    tone: "warning",
    risks: ["隔离下载", "沙箱保存"],
  },
  script_evaluation: {
    label: "页面脚本执行",
    description: "Agent 请求在当前页面上下文执行任意 JavaScript。",
    tone: "danger",
    risks: ["页面代码执行", "高风险"],
  },
  cross_origin_submit: {
    label: "跨域提交",
    description: "Agent 请求向不同 Origin 提交表单或数据。",
    tone: "danger",
    risks: ["跨域提交", "数据外发"],
  },
  payment: {
    label: "支付操作",
    description: "Agent 请求执行支付、下单或结账流程。",
    tone: "danger",
    risks: ["资金操作", "高风险"],
  },
  request_human: {
    label: "请求人工协助",
    description: "Agent 请求暂停并等待人工登录、验证或确认。",
    tone: "info",
    risks: ["人工接管"],
  },
  unknown: {
    label: "未知浏览器操作",
    description: "宿主请求人工确认一项未分类的敏感操作。",
    tone: "warning",
    risks: ["需人工确认"],
  },
};

const STATUS_LABEL: Record<BrowserApprovalStatus, string> = {
  pending: "待审批",
  approved: "已允许",
  denied: "已拒绝",
  expired: "已过期",
  unknown: "未知状态",
};

const EXECUTABLE_PATTERN =
  /\.(exe|dmg|pkg|msi|bat|cmd|sh|ps1|dll|so|dylib|html?|svg|wasm)$/i;

function asSummaryRecord(value: unknown): SummaryRecord | null {
  if (typeof value !== "object" || value === null || Array.isArray(value)) {
    return null;
  }
  return value as SummaryRecord;
}

function summaryString(
  record: SummaryRecord,
  keys: readonly string[],
): string | undefined {
  for (const key of keys) {
    const value = record[key];
    if (typeof value === "string" && value.trim().length > 0) {
      return value.trim();
    }
  }
  return undefined;
}

function summaryNumber(
  record: SummaryRecord,
  keys: readonly string[],
): number | undefined {
  for (const key of keys) {
    const value = record[key];
    if (typeof value === "number" && Number.isFinite(value) && value >= 0) {
      return value;
    }
  }
  return undefined;
}

function redirectChainOf(summary: SummaryRecord): string[] {
  for (const key of [
    "redirect_chain",
    "navigation_hops",
    "redirects",
    "hops",
  ]) {
    const value = summary[key];
    if (!Array.isArray(value)) {
      continue;
    }
    const hops: string[] = [];
    for (const entry of value) {
      if (typeof entry === "string" && entry.trim().length > 0) {
        hops.push(entry.trim());
      } else if (typeof entry === "object" && entry !== null) {
        const record = entry as SummaryRecord;
        const hop =
          summaryString(record, ["url", "to", "origin", "target"]) ??
          summaryString(record, ["from"]);
        if (hop) {
          hops.push(hop);
        }
      }
    }
    if (hops.length > 0) {
      return hops;
    }
  }
  const from = summaryString(summary, [
    "from_origin",
    "redirect_from",
    "source_origin",
  ]);
  const to = summaryString(summary, ["target_url", "redirect_to", "url"]);
  return [from, to].filter((item): item is string => Boolean(item));
}

function fileDetailOf(value: unknown): FileDetail | null {
  if (typeof value === "string" && value.trim().length > 0) {
    return { name: value.trim() };
  }
  const record = asSummaryRecord(value);
  if (!record) {
    return null;
  }
  const name = summaryString(record, [
    "filename",
    "name",
    "fileName",
    "path",
    "sandbox_path",
  ]);
  if (!name) {
    return null;
  }
  return {
    name,
    mime: summaryString(record, ["mime", "mime_type", "content_type"]),
    sizeBytes: summaryNumber(record, [
      "size_bytes",
      "sizeBytes",
      "size",
      "bytes",
    ]),
    path: summaryString(record, ["sandbox_path", "source_path", "path"]),
  };
}

function fileDetailsOf(summary: SummaryRecord): FileDetail[] {
  const details: FileDetail[] = [];
  const seen = new Set<string>();
  const push = (detail: FileDetail | null) => {
    if (!detail || seen.has(detail.name)) {
      return;
    }
    seen.add(detail.name);
    details.push(detail);
  };
  for (const key of ["files", "uploads", "attachments"]) {
    const value = summary[key];
    if (Array.isArray(value)) {
      for (const entry of value) {
        push(fileDetailOf(entry));
      }
    }
  }
  push(fileDetailOf(summary.file));
  push(fileDetailOf(summary.download));
  const direct = fileDetailOf(summary);
  if (direct) {
    push({
      ...direct,
      mime: direct.mime ?? summaryString(summary, ["mime", "mime_type"]),
      sizeBytes:
        direct.sizeBytes ??
        summaryNumber(summary, ["size_bytes", "sizeBytes", "size"]),
      path:
        direct.path ?? summaryString(summary, ["sandbox_path", "source_path"]),
    });
  }
  return details;
}

function formatBytes(value: number): string {
  if (value >= 1024 * 1024) {
    return `${(value / (1024 * 1024)).toFixed(1)} MB`;
  }
  if (value >= 1024) {
    return `${(value / 1024).toFixed(0)} KB`;
  }
  return `${Math.round(value)} B`;
}

function riskTagsFor(
  kind: BrowserApprovalActionKind,
  files: FileDetail[],
): string[] {
  const meta = ACTION_META[kind] ?? ACTION_META.unknown;
  const tags = [...meta.risks];
  if (
    kind === "download_file" &&
    files.some((file) => EXECUTABLE_PATTERN.test(file.name))
  ) {
    tags.push("可执行/活跃内容");
  }
  return tags;
}

function nextHrefFor(summary: SummaryRecord): string | undefined {
  return summaryString(summary, [
    "target_url",
    "url",
    "destination",
    "redirect_to",
  ]);
}

/**
 * Browser-sensitive action approval card. It mirrors the existing tool
 * approval card language while surfacing the action kind, target origin,
 * redirect chain, file details and risk tags before a decision.
 */
export function BrowserApprovalCard({
  approval,
  onDecide,
  busy = false,
  error = null,
  onOpenBrowser,
}: BrowserApprovalCardProps) {
  const meta = ACTION_META[approval.action_kind] ?? ACTION_META.unknown;
  const summary = asSummaryRecord(approval.payload_summary) ?? {};
  const redirects = redirectChainOf(summary);
  const files = fileDetailsOf(summary);
  const risks = riskTagsFor(approval.action_kind, files);
  const destination = nextHrefFor(summary);
  const reason = summaryString(summary, ["reason", "message", "prompt"]);
  const resolved = approval.status !== "pending";

  return (
    <Card
      className="border-warning/60 bg-warning-surface/90"
      data-browser-approval-id={approval.approval_id}
    >
      <CardHeader>
        <div className="flex min-w-0 items-center gap-1.5">
          <ShieldAlert
            aria-hidden="true"
            className="size-4 shrink-0 text-warning"
          />
          <CardTitle>浏览器操作审批</CardTitle>
        </div>
        <span className="flex flex-wrap items-center gap-1 text-xs text-muted-foreground">
          <Badge tone={meta.tone}>{meta.label}</Badge>
          <span aria-live="polite">{STATUS_LABEL[approval.status]}</span>
        </span>
      </CardHeader>
      <CardContent className="flex flex-col gap-2.5">
        <p className="text-xs text-foreground/90">{meta.description}</p>

        <div className="flex flex-wrap items-center gap-1.5">
          {risks.map((risk) => (
            <Badge
              key={risk}
              tone={
                risk.includes("高风险") ||
                risk.includes("资金") ||
                risk.includes("可执行") ||
                risk.includes("代码执行")
                  ? "danger"
                  : "warning"
              }
            >
              {risk}
            </Badge>
          ))}
        </div>

        <div className="flex flex-col gap-1 rounded-md border border-border/70 bg-surface/80 px-2.5 py-2">
          <div className="flex items-center gap-1.5 text-xs">
            <Globe
              aria-hidden="true"
              className="size-3.5 shrink-0 text-muted-foreground"
            />
            <span className="text-muted-foreground">来源 Origin</span>
            <span className="min-w-0 truncate font-mono text-[11px] font-medium text-foreground">
              {approval.target_origin || "unknown origin"}
            </span>
          </div>
          {destination && destination !== approval.target_origin ? (
            <div className="flex items-center gap-1.5 text-xs">
              <ArrowRight
                aria-hidden="true"
                className="size-3.5 shrink-0 text-muted-foreground"
              />
              <span className="text-muted-foreground">目标地址</span>
              <span className="min-w-0 truncate font-mono text-[11px] text-foreground">
                {destination}
              </span>
            </div>
          ) : null}
          {redirects.length > 0 ? (
            <div className="flex flex-col gap-1">
              <span className="text-[11px] text-muted-foreground">
                重定向链路
              </span>
              <div className="flex flex-wrap items-center gap-1">
                {redirects.map((hop, index) => (
                  <span
                    key={`${hop}-${index}`}
                    className="flex items-center gap-1"
                  >
                    {index > 0 ? (
                      <ChevronRight
                        aria-hidden="true"
                        className="size-3 text-muted-foreground"
                      />
                    ) : null}
                    <span className="max-w-56 truncate rounded bg-surface-muted px-1.5 py-0.5 font-mono text-[10px] text-foreground">
                      {hop}
                    </span>
                  </span>
                ))}
              </div>
            </div>
          ) : null}
        </div>

        {files.length > 0 ? (
          <div className="flex flex-col gap-1 rounded-md border border-border/70 bg-surface/80 px-2.5 py-2">
            <span className="flex items-center gap-1.5 text-xs text-muted-foreground">
              {approval.action_kind === "upload_file" ? (
                <Upload aria-hidden="true" className="size-3.5" />
              ) : (
                <Download aria-hidden="true" className="size-3.5" />
              )}
              {approval.action_kind === "upload_file"
                ? "上传文件详情"
                : "下载文件详情"}
            </span>
            <ul className="flex flex-col gap-1">
              {files.map((file) => (
                <li
                  key={`${file.name}-${file.sizeBytes ?? 0}`}
                  className="flex items-center gap-2 rounded bg-surface px-2 py-1 text-xs"
                >
                  <FileUp
                    aria-hidden="true"
                    className="size-3.5 shrink-0 text-muted-foreground"
                  />
                  <span
                    className="min-w-0 flex-1 truncate font-medium text-foreground"
                    title={file.path ?? file.name}
                  >
                    {file.name}
                  </span>
                  <span className="shrink-0 font-mono text-[10px] text-muted-foreground">
                    {[
                      file.mime,
                      file.sizeBytes !== undefined
                        ? formatBytes(file.sizeBytes)
                        : null,
                    ]
                      .filter(Boolean)
                      .join(" · ")}
                  </span>
                </li>
              ))}
            </ul>
          </div>
        ) : null}

        {reason ? (
          <p className="text-xs text-foreground">
            <span className="text-muted-foreground">说明：</span>
            {reason}
          </p>
        ) : null}

        {error ? (
          <p role="alert" className="text-xs text-danger">
            {error}
          </p>
        ) : null}

        <div className="flex flex-wrap gap-1.5 pt-0.5">
          <Button
            size="sm"
            title="Allow once"
            disabled={busy || resolved}
            onClick={() => void onDecide("once")}
          >
            {busy ? (
              <Spinner size="md" />
            ) : (
              <ShieldCheck aria-hidden="true" className="size-3.5" />
            )}
            仅本次允许
          </Button>
          <Button
            size="sm"
            variant="outline"
            title="Deny"
            disabled={busy || resolved}
            onClick={() => void onDecide("deny")}
          >
            拒绝
          </Button>
          <Button
            size="sm"
            variant="secondary"
            title="Allow for this session"
            disabled={busy || resolved}
            onClick={() => void onDecide("session")}
          >
            会话允许
          </Button>
          {onOpenBrowser ? (
            <Button
              size="sm"
              variant="secondary"
              disabled={busy}
              onClick={onOpenBrowser}
            >
              <Globe aria-hidden="true" className="size-3.5" />
              打开浏览器
            </Button>
          ) : null}
        </div>
      </CardContent>
    </Card>
  );
}
