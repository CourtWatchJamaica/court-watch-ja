// Jamaican payroll deductions for the Chambers calculator.
//
// Sources, both from Tax Administration Jamaica (updated April 2025):
//   Payroll taxes, threshold, NIS ceiling and bands:
//   https://www.jamaicatax.gov.jm/documents/10194/53547865/Payroll+Taxes+and+Statutory+Contributions+%28Employee+Employer%29.pdf/bef9095b-fb2d-db4a-5de4-b19405bd8631
//   Threshold and age relief by year, 2013-2028:
//   https://www.jamaicatax.gov.jm/documents/10194/15307403/INDIVIDUAL_INCOME_TAX_RATES_THRESHOLD_AND_EXEMPTIONS_2013-2028.pdf/c0987986-f35c-7106-85a4-d488a6f52627

/**
 * Annual income tax threshold, by the date it takes effect.
 * For the next change, add one line here.  Keep the oldest date first.
 */
export const TAX_THRESHOLDS: { from: string; annual: number }[] = [
  { from: "2024-04-01", annual: 1_700_088 },
  { from: "2025-04-01", annual: 1_799_376 },
  { from: "2026-04-01", annual: 1_902_360 },
  { from: "2027-04-01", annual: 2_003_496 }, // published by TAJ in advance; recheck before April 2027
];

/** Extra tax-free income for people aged 65 and over, per year. */
export const AGE_RELIEF_ANNUAL = 250_040;
/** NIS: 3% of gross pay up to $5,000,000 a year. */
export const NIS_MAX_ANNUAL = 150_000;
const UPPER_BAND_STARTS_ANNUAL = 6_000_000;

/** The threshold in force on a "YYYY-MM-DD" date. */
export function thresholdOn(date: string): { from: string; annual: number } {
  let current = TAX_THRESHOLDS[0];
  for (const row of TAX_THRESHOLDS) {
    if (row.from <= date) current = row;
  }
  return current;
}

export interface PAYEResult {
  grossMonthly: number;
  nisMonthly: number;
  pensionMonthly: number;
  statutoryMonthly: number;
  edTaxMonthly: number;
  nhtMonthly: number;
  payeMonthly: number;
  netMonthly: number;
  belowThreshold: boolean;
  /** Annual, including age relief where it applies. */
  threshold: number;
  /** When this threshold took effect, "YYYY-MM-DD". */
  effectiveFrom: string;
}

export function calcPAYE(
  grossMonthly: number,
  isOver65: boolean,
  pensionMonthly: number,
  date: string,
): PAYEResult {
  const grossAnnual = grossMonthly * 12;
  const pensionAnnual = pensionMonthly * 12;

  const nisAnnual = Math.min(grossAnnual * 0.03, NIS_MAX_ANNUAL);
  const statutoryAnnual = Math.max(0, grossAnnual - nisAnnual - pensionAnnual);
  const edTaxAnnual = statutoryAnnual * 0.0225;
  const nhtAnnual = grossAnnual * 0.02;

  const { from, annual } = thresholdOn(date);
  const threshold = annual + (isOver65 ? AGE_RELIEF_ANNUAL : 0);
  const taxableAnnual = Math.max(0, statutoryAnnual - threshold);
  const lowerBand = UPPER_BAND_STARTS_ANNUAL - threshold;
  const payeAnnual =
    Math.min(taxableAnnual, lowerBand) * 0.25 +
    Math.max(0, taxableAnnual - lowerBand) * 0.3;

  const netAnnual =
    grossAnnual - nisAnnual - pensionAnnual - edTaxAnnual - nhtAnnual - payeAnnual;

  return {
    grossMonthly,
    nisMonthly: nisAnnual / 12,
    pensionMonthly,
    statutoryMonthly: statutoryAnnual / 12,
    edTaxMonthly: edTaxAnnual / 12,
    nhtMonthly: nhtAnnual / 12,
    payeMonthly: payeAnnual / 12,
    netMonthly: netAnnual / 12,
    belowThreshold: taxableAnnual === 0,
    threshold,
    effectiveFrom: from,
  };
}
