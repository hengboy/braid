import { describe, expect, it } from "vitest";
import {
  DRAWER_COMPACT_REGION_PERCENT,
  DRAWER_MAX_REGION_PERCENT,
  DRAWER_MIN_REGION_PERCENT,
  DRAWER_WIDE_REGION_PERCENT,
  drawerGroupPercent,
} from "@/app/use-review-drawer";

describe("drawerGroupPercent", () => {
  it("converts a region percentage into a group percentage", () => {
    expect(drawerGroupPercent(DRAWER_WIDE_REGION_PERCENT, 1000, 200)).toBe(48);
    expect(drawerGroupPercent(DRAWER_COMPACT_REGION_PERCENT, 1000, 200)).toBe(
      24,
    );
    expect(drawerGroupPercent(DRAWER_MAX_REGION_PERCENT, 1000, 200)).toBe(56);
  });

  it("treats a collapsed sidebar as the full group", () => {
    expect(drawerGroupPercent(DRAWER_WIDE_REGION_PERCENT, 1000, 0)).toBe(60);
  });

  it("returns null when the region has no usable extent", () => {
    expect(drawerGroupPercent(DRAWER_WIDE_REGION_PERCENT, 0, 200)).toBeNull();
    expect(
      drawerGroupPercent(DRAWER_WIDE_REGION_PERCENT, Number.NaN, 200),
    ).toBeNull();
    expect(
      drawerGroupPercent(DRAWER_WIDE_REGION_PERCENT, 1000, 1000),
    ).toBeNull();
  });

  it("clamps a negative sidebar width to the full group", () => {
    expect(drawerGroupPercent(DRAWER_WIDE_REGION_PERCENT, 1000, -50)).toBe(60);
    expect(drawerGroupPercent(DRAWER_MIN_REGION_PERCENT, 1000, -50)).toBe(30);
  });
});
