import assert from "node:assert/strict";
import { test } from "node:test";
import {
  CPR_TASKS,
  addWorkingDays,
  calcDeadline,
  countWorkingDays,
  holidayName,
} from "../src/lib/court-deadlines.ts";

const task = (id) => CPR_TASKS.find((t) => t.id === id);
const defence = (served, today = served) =>
  calcDeadline(served, task("file_defence"), 0, today);

test("only File Defence and Custom Deadline are offered", () => {
  assert.deepEqual(CPR_TASKS.map((t) => t.id), ["file_defence", "custom"]);
});

test("defence: 42 calendar days, service day not counted, weekends counted", () => {
  // Mon 2 Nov 2026 + 42 days = Mon 14 Dec 2026, an open day.
  const r = defence("2026-11-02");
  assert.equal(r.deadline, "2026-12-14");
  assert.equal(r.daysFromToday, 42);
  assert.equal(r.unit, "calendar");
  assert.ok(!r.steps.some((s) => s.includes("closed")));
});

test("defence: last day on a weekend moves to Monday", () => {
  // Sat 2 Jan 2027 + 42 = Sat 13 Feb 2027.
  const r = defence("2027-01-02");
  assert.equal(r.deadline, "2027-02-15");
  assert.ok(r.steps.some((s) => s.includes("closed") && s.includes("weekend")));
  // One day later also lands on that weekend.
  assert.equal(defence("2027-01-03").deadline, "2027-02-15");
  assert.equal(defence("2027-01-04").deadline, "2027-02-15");
});

test("defence: last day on a public holiday moves to the next open day", () => {
  // Wed 30 Dec 2026 + 42 = Wed 10 Feb 2027, Ash Wednesday.
  const r = defence("2026-12-30");
  assert.equal(r.deadline, "2027-02-11");
  assert.ok(r.steps.some((s) => s.includes("Ash Wednesday")));
});

test("defence: holiday running into a weekend skips all closed days", () => {
  // Fri 13 Nov 2026 + 42 = Fri 25 Dec; 26 is Boxing Day, 27 a Sunday.
  assert.equal(defence("2026-11-13").deadline, "2026-12-28");
  // Good Friday 26 Mar 2027 runs to Easter Monday 29 Mar.
  assert.equal(defence("2027-02-12").deadline, "2027-03-30");
});

test("holidays inside the period do not extend it", () => {
  // Christmas, Boxing Day and New Year's Day all fall inside; none is added.
  assert.equal(defence("2026-12-01").deadline, "2027-01-12");
});

test("holiday weekend rules", () => {
  assert.equal(holidayName("2027-05-24"), "Labour Day (observed)"); // Sunday
  assert.equal(holidayName("2026-05-25"), "Labour Day (observed)"); // Saturday
  assert.equal(holidayName("2027-08-02"), "Emancipation Day (observed)"); // Sunday
  assert.equal(holidayName("2028-01-03"), null); // New Year's on a Saturday stays put
  assert.ok(holidayName("2022-12-27")); // Christmas on a Sunday: 26 and 27
  assert.equal(holidayName("2027-12-27"), null); // needs an appointment; not assumed
  assert.equal(holidayName("2026-10-19"), "National Heroes Day");
  assert.equal(holidayName("2027-03-29"), "Easter Monday");
});

test("past and urgent flags", () => {
  assert.ok(defence("2026-11-02", "2026-12-15").isPast);
  assert.equal(defence("2026-11-02", "2026-12-15").daysFromToday, -1);
  const dueToday = defence("2026-11-02", "2026-12-14");
  assert.ok(!dueToday.isPast && dueToday.isUrgent);
  assert.ok(!defence("2026-11-02", "2026-11-03").isUrgent);
});

test("custom deadline still counts working days before a date", () => {
  // Five working days before Mon 4 Jan 2027, over New Year's Day.
  const r = calcDeadline("2027-01-04", task("custom"), 5, "2026-12-01");
  assert.equal(r.deadline, "2026-12-24");
  assert.equal(r.unit, "working");
  assert.equal(addWorkingDays("2026-12-24", 1, 1), "2026-12-28");
  assert.equal(countWorkingDays("2026-12-24", "2026-12-28"), 1);
  assert.equal(calcDeadline("2027-01-04", task("custom"), 0, "2026-12-01"), null);
  assert.equal(calcDeadline("", task("custom"), 5, "2026-12-01"), null);
});
