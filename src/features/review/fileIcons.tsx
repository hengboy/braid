import {
  Braces,
  Cpu,
  FileCode2,
  FileImage,
  FileText,
  File as GenericFile,
} from "lucide-react";

/** Compact file family a tree row renders as its leading icon. */
export type FileKind =
  | "markdown"
  | "typescript"
  | "rust"
  | "json"
  | "image"
  | "file";

const KIND_BY_EXTENSION: Record<string, FileKind> = {
  md: "markdown",
  markdown: "markdown",
  mdx: "markdown",
  ts: "typescript",
  tsx: "typescript",
  mts: "typescript",
  cts: "typescript",
  rs: "rust",
  json: "json",
  jsonc: "json",
  png: "image",
  jpg: "image",
  jpeg: "image",
  gif: "image",
  webp: "image",
  avif: "image",
  bmp: "image",
  ico: "image",
  svg: "image",
};

/** Classifies a file name by its lowercase extension. */
export function fileKind(name: string): FileKind {
  const dot = name.lastIndexOf(".");
  if (dot <= 0 || dot === name.length - 1) {
    return "file";
  }
  return KIND_BY_EXTENSION[name.slice(dot + 1).toLowerCase()] ?? "file";
}

const ICON_BY_KIND: Record<FileKind, typeof GenericFile> = {
  markdown: FileText,
  typescript: FileCode2,
  rust: Cpu,
  json: Braces,
  image: FileImage,
  file: GenericFile,
};

/** Decorative icon matching one classified file family. */
export function FileKindIcon({
  kind,
  className,
}: {
  kind: FileKind;
  className?: string;
}) {
  const Icon = ICON_BY_KIND[kind];
  return <Icon aria-hidden="true" className={className} />;
}
