import { Globe } from "lucide-react";
import { useState } from "react";

/** Favicon image with the fallback globe used by browser surfaces. */
export function SiteFavicon({ url }: { url?: string | null }) {
  const [failedUrl, setFailedUrl] = useState<string | null>(null);
  if (url && failedUrl !== url) {
    return (
      <img
        src={url}
        alt=""
        aria-hidden="true"
        className="size-4 shrink-0 rounded-xs object-contain"
        onError={() => setFailedUrl(url)}
      />
    );
  }
  return (
    <Globe
      aria-hidden="true"
      className="size-3.5 shrink-0 text-muted-foreground"
    />
  );
}
