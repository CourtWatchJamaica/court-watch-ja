/**
 * Parish Court case listings (names and charges of accused people).
 *
 * Off unless NEXT_PUBLIC_PARISH_COURT_ENABLED is exactly "true" at build time.
 * This only controls links and pages: the data itself is protected by the
 * backend's own PARISH_COURT_ENABLED setting, so both must be on.
 */
export const PARISH_COURT_ENABLED =
  process.env.NEXT_PUBLIC_PARISH_COURT_ENABLED === "true";
