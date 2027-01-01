// Court deadline arithmetic for the Chambers calculator.
//
// Dates are plain "YYYY-MM-DD" strings and all arithmetic is done in UTC, so
// the answer never depends on the time zone of the user's device.
//
// Rules: Civil Procedure Rules 2002 (Jamaica), 2006 revision.
// https://moj.gov.jm/sites/default/files/pdf/JAMAICA.Civil%20Procedure%20Rules.2006.pdf
//   r. 3.2(2)-(3)  days are clear days: the day the period starts is not counted.
//   r. 3.2(4)      weekends and closed days are skipped only when the period is
//                  7 days or less, so they DO count in a 42-day period.
//   r. 3.2(5)      if the registry is closed on the last day, the filing is in
//                  time if made on the next day the registry is open.
//   r. 10.3(1)     a defence is due within 42 days after service of the claim form.

const DAY_MS = 86_400_000;

function toUtc(ymd: string): number {
  return Date.parse(`${ymd}T00:00:00Z`);
}

function toYmd(ms: number): string {
  return new Date(ms).toISOString().slice(0, 10);
}

export function addCalendarDays(ymd: string, days: number): string {
  return toYmd(toUtc(ymd) + days * DAY_MS);
}

/** Whole calendar days from `from` to `to`; negative when `to` is earlier. */
export function calendarDaysBetween(from: string, to: string): number {
  return Math.round((toUtc(to) - toUtc(from)) / DAY_MS);
}

function dayOfWeek(ymd: string): number {
  return new Date(toUtc(ymd)).getUTCDay(); // 0 = Sunday
}

export function isWeekend(ymd: string): boolean {
  const dow = dayOfWeek(ymd);
  return dow === 0 || dow === 6;
}

function easterSunday(year: number): string {
  const a = year % 19;
  const b = Math.floor(year / 100);
  const c = year % 100;
  const d = Math.floor(b / 4);
  const e = b % 4;
  const f = Math.floor((b + 8) / 25);
  const g = Math.floor((b - f + 1) / 3);
  const h = (19 * a + b - d - g + 15) % 30;
  const i = Math.floor(c / 4);
  const k = c % 4;
  const l = (32 + 2 * e + 2 * i - h - k) % 7;
  const m = Math.floor((a + 11 * h + 22 * l) / 451);
  const month = Math.floor((h + l - 7 * m + 114) / 31);
  const day = ((h + l - 7 * m + 114) % 31) + 1;
  return toYmd(Date.UTC(year, month - 1, day));
}

/**
 * Jamaica's public general holidays for one year, by date.
 *
 * Weekend rules in the Holidays (Public General) Act: New Year's, Emancipation
 * and Independence Day move to Monday from a Sunday only; Labour Day moves from
 * a Saturday or a Sunday; when Christmas is a Sunday, 26 and 27 December are
 * both holidays.  The Act does not move Boxing Day from a Sunday.  The Minister
 * has appointed the Monday in such years (2010, 2021), but that is announced
 * each time, so it is not assumed here: guessing would show a later deadline.
 */
function buildHolidays(year: number): Map<string, string> {
  const days = new Map<string, string>();
  const fixed = (monthDay: string, name: string, movesFromSaturday = false) => {
    const date = `${year}-${monthDay}`;
    days.set(date, name);
    const dow = dayOfWeek(date);
    if (dow === 0) days.set(addCalendarDays(date, 1), `${name} (observed)`);
    if (dow === 6 && movesFromSaturday) {
      days.set(addCalendarDays(date, 2), `${name} (observed)`);
    }
  };
  fixed("01-01", "New Year's Day");
  fixed("05-23", "Labour Day", true);
  fixed("08-01", "Emancipation Day");
  fixed("08-06", "Independence Day");

  days.set(`${year}-12-25`, "Christmas Day");
  days.set(`${year}-12-26`, "Boxing Day");
  if (dayOfWeek(`${year}-12-25`) === 0) {
    days.set(`${year}-12-27`, "Christmas holiday (observed)");
  }

  const easter = easterSunday(year);
  days.set(addCalendarDays(easter, -46), "Ash Wednesday");
  days.set(addCalendarDays(easter, -2), "Good Friday");
  days.set(addCalendarDays(easter, 1), "Easter Monday");

  // National Heroes Day: third Monday of October.
  const firstMonday = (8 - dayOfWeek(`${year}-10-01`)) % 7;
  days.set(addCalendarDays(`${year}-10-01`, firstMonday + 14), "National Heroes Day");
  return days;
}

const holidayCache = new Map<number, Map<string, string>>();

/** The public holiday on this date, or null. */
export function holidayName(ymd: string): string | null {
  const year = Number(ymd.slice(0, 4));
  let days = holidayCache.get(year);
  if (!days) {
    days = buildHolidays(year);
    holidayCache.set(year, days);
  }
  return days.get(ymd) ?? null;
}

function isCourtOpen(ymd: string): boolean {
  return !isWeekend(ymd) && !holidayName(ymd);
}

export function addWorkingDays(from: string, days: number, dir: 1 | -1): string {
  let date = from;
  for (let left = days; left > 0; ) {
    date = addCalendarDays(date, dir);
    if (isCourtOpen(date)) left--;
  }
  return date;
}

/** Working days after `from` up to and including `to`; negative when past. */
export function countWorkingDays(from: string, to: string): number {
  const past = to < from;
  const [start, end] = past ? [to, from] : [from, to];
  let count = 0;
  for (let date = start; date < end; ) {
    date = addCalendarDays(date, 1);
    if (isCourtOpen(date)) count++;
  }
  return past ? -count : count;
}

export interface CprTask {
  id: string;
  label: string;
  days: number;
  /** Calendar days count weekends and holidays; working days skip them. */
  unit: "calendar" | "working";
  direction: "before" | "after";
  dateLabel: string;
  description: string;
}

export const CPR_TASKS: CprTask[] = [
  {
    id: "file_defence",
    label: "File Defence",
    days: 42,
    unit: "calendar",
    direction: "after",
    dateLabel: "Date Claim Form Was Served",
    description: "42 calendar days after service of the claim form (CPR r. 10.3)",
  },
  {
    id: "custom",
    label: "Custom Deadline",
    days: 0,
    unit: "working",
    direction: "before",
    dateLabel: "Reference Date",
    description: "Enter your own number of working days before a date",
  },
];

export interface DeadlineResult {
  deadline: string;
  /** In the task's own unit; negative when the deadline has passed. */
  daysFromToday: number;
  unit: CprTask["unit"];
  steps: string[];
  isPast: boolean;
  isUrgent: boolean;
}

export function formatLongDate(ymd: string): string {
  return new Date(toUtc(ymd)).toLocaleDateString("en-JM", {
    weekday: "long", day: "numeric", month: "long", year: "numeric", timeZone: "UTC",
  });
}

export function calcDeadline(
  refDate: string,
  task: CprTask,
  customDays: number,
  today: string,
): DeadlineResult | null {
  const days = task.id === "custom" ? customDays : task.days;
  if (!refDate || Number.isNaN(toUtc(refDate)) || days <= 0) return null;

  const dir = task.direction === "before" ? -1 : 1;
  const steps = [`Reference: ${formatLongDate(refDate)}`];
  let deadline: string;

  if (task.unit === "working") {
    deadline = addWorkingDays(refDate, days, dir);
    steps.push(
      `Count ${days} working days ${task.direction}, skipping weekends & public holidays`,
    );
  } else {
    deadline = addCalendarDays(refDate, days * dir);
    steps.push(
      `Count ${days} calendar days ${task.direction}, including weekends & public holidays, starting the day after service: ${formatLongDate(deadline)}`,
    );
    if (!isCourtOpen(deadline)) {
      const reason = holidayName(deadline) ?? "weekend";
      while (!isCourtOpen(deadline)) deadline = addCalendarDays(deadline, 1);
      steps.push(
        `Court office closed that day (${reason}), so the next open day counts (CPR r. 3.2(5))`,
      );
    }
  }
  steps.push(`Deadline: ${formatLongDate(deadline)}`);

  const isPast = deadline < today;
  return {
    deadline,
    daysFromToday:
      task.unit === "working"
        ? countWorkingDays(today, deadline)
        : calendarDaysBetween(today, deadline),
    unit: task.unit,
    steps,
    isPast,
    isUrgent: !isPast && countWorkingDays(today, deadline) <= 5,
  };
}
