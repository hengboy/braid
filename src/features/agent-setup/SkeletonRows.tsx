import { Skeleton } from "@/components/ui/skeleton";

/** Placeholder rows shared by the setup and imported-history panels. */
export function SkeletonRows({ count = 4 }: { count?: number }) {
  return (
    <div className="flex flex-col gap-2" aria-hidden="true">
      {Array.from({ length: count }, (_, index) => (
        <Skeleton
          key={index}
          className="h-[62px] rounded-card border border-border bg-surface-muted/60"
        />
      ))}
    </div>
  );
}
