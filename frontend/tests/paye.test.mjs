import assert from "node:assert/strict";
import { test } from "node:test";
import { TAX_THRESHOLDS, calcPAYE, thresholdOn } from "../src/lib/paye.ts";

const near = (actual, expected) =>
  assert.ok(Math.abs(actual - expected) < 0.005, `${actual} is not ${expected}`);

test("threshold follows the start dates", () => {
  assert.equal(thresholdOn("2025-04-01").annual, 1_799_376);
  assert.equal(thresholdOn("2026-03-31").annual, 1_799_376);
  assert.equal(thresholdOn("2026-04-01").annual, 1_902_360);
  assert.equal(thresholdOn("2027-03-31").annual, 1_902_360);
  assert.equal(thresholdOn("2027-04-01").annual, 2_003_496);
  assert.equal(thresholdOn("2020-01-01"), TAX_THRESHOLDS[0]);
});

test("the table is in date order", () => {
  const dates = TAX_THRESHOLDS.map((t) => t.from);
  assert.deepEqual(dates, [...dates].sort());
});

test("gross 200,000 a month pays 2,145.50 less PAYE from April 2026", () => {
  const before = calcPAYE(200_000, false, 0, "2026-03-31");
  const after = calcPAYE(200_000, false, 0, "2026-04-01");
  near(before.payeMonthly, 11_013);
  near(after.payeMonthly, 8_867.5);
  near(before.payeMonthly - after.payeMonthly, 2_145.5);
  // Nothing else changed.
  near(after.netMonthly - before.netMonthly, 2_145.5);
});

test("matches TAJ's worked example, April 2025: 480,000 with 4% pension", () => {
  const r = calcPAYE(480_000, false, 19_200, "2025-04-30");
  near(r.nisMonthly, 12_500);
  near(r.statutoryMonthly, 448_300);
  near(r.edTaxMonthly, 10_086.75);
  near(r.nhtMonthly, 9_600);
  near(r.payeMonthly, 74_588);
  near(r.netMonthly, 354_025.25);
});

test("matches TAJ's worked example, April 2026: 875,000 with 10% pension", () => {
  const r = calcPAYE(875_000, false, 87_500, "2026-04-30");
  near(r.nisMonthly, 12_500);
  near(r.statutoryMonthly, 775_000);
  near(r.edTaxMonthly, 17_437.5);
  near(r.nhtMonthly, 17_500);
  near(r.payeMonthly, 85_367.5 + 82_500); // 25% band plus 30% band
  near(r.netMonthly, 572_195);
});

test("age relief adds 250,040 to the threshold", () => {
  const r = calcPAYE(200_000, true, 0, "2026-04-01");
  assert.equal(r.threshold, 1_902_360 + 250_040);
  near(calcPAYE(200_000, false, 0, "2026-04-01").payeMonthly - r.payeMonthly, (250_040 / 12) * 0.25);
});

test("no income tax at or below the threshold", () => {
  const r = calcPAYE(150_000, false, 0, "2026-04-01");
  assert.ok(r.belowThreshold);
  assert.equal(r.payeMonthly, 0);
});
