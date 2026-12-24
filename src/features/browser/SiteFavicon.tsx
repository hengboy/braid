import { Globe } from "lucide-react";
import { type ReactNode, useState } from "react";
import { cn } from "@/lib/utils";

export type SiteFaviconProps = {
  url?: string | null;
  /** Extra classes applied to the favicon image. */
  className?: string;
  /** Rendered instead of the default Globe when no usable image remains. */
  fallback?: ReactNode;
  /** Optional test id applied to the favicon image element. */
  testId?: string;
};

/** Favicon image with the fallback globe used by browser surfaces. */
export function SiteFavicon({
  url,
  className,
  fallback,
  testId,
}: SiteFaviconProps) {
  const [failedUrl, setFailedUrl] = useState<string | null>(null);
  if (url && failedUrl !== url) {
    return (
      <img
        src={url}
        alt=""
        aria-hidden="true"
        data-testid={testId}
        className={cn("size-4 shrink-0 rounded-xs object-contain", className)}
        onError={() => setFailedUrl(url)}
      />
    );
  }
  if (fallback !== undefined && fallback !== null) {
    return <>{fallback}</>;
  }
  return (
    <Globe
      aria-hidden="true"
      className="size-3.5 shrink-0 text-muted-foreground"
    />
  );
}
