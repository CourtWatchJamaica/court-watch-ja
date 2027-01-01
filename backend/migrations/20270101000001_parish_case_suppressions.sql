-- Hidden Parish Court listings (correction / removal requests).
--
-- The listing rows themselves are kept in parish_court_cases.  A row here
-- hides every stored copy of that listing and stops the scraper from adding
-- it again, including when the same charge is repeated in a later week's list.

-- Identity of a listing: parish + accused + offence, ignoring case, spacing
-- and punctuation (OCR varies those from week to week).  Listings with no
-- accused name are told apart by their source PDF instead.  Hashed so the
-- suppressions table does not itself store the name of the person who asked
-- to be removed.
CREATE OR REPLACE FUNCTION parish_listing_key(
    p_parish  TEXT,
    p_accused TEXT,
    p_offence TEXT,
    p_pdf_url TEXT
) RETURNS TEXT
LANGUAGE sql
IMMUTABLE
AS $$
    SELECT md5(
        lower(regexp_replace(COALESCE(p_parish,  ''), '[^[:alnum:]]+', '', 'g')) || '|' ||
        lower(regexp_replace(COALESCE(p_accused, ''), '[^[:alnum:]]+', '', 'g')) || '|' ||
        lower(regexp_replace(COALESCE(p_offence, ''), '[^[:alnum:]]+', '', 'g')) ||
        CASE
            WHEN regexp_replace(COALESCE(p_accused, ''), '[^[:alnum:]]+', '', 'g') = ''
            THEN '|' || COALESCE(p_pdf_url, '')
            ELSE ''
        END
    )
$$;

CREATE TABLE IF NOT EXISTS parish_case_suppressions (
    id             SERIAL PRIMARY KEY,
    listing_key    TEXT        NOT NULL UNIQUE,
    -- The row the admin clicked.  Not a foreign key: the suppression must
    -- outlive the row.
    parish_case_id INTEGER     NOT NULL,
    reason         TEXT,
    created_by     INTEGER     REFERENCES users(id) ON DELETE SET NULL,
    created_at     TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

-- The live database is hosted on Supabase, which can serve any table in the
-- public schema over its own REST API when row level security is off.  The
-- backend connects as the table owner, so these do not affect it.
ALTER TABLE parish_case_suppressions ENABLE ROW LEVEL SECURITY;
ALTER TABLE parish_court_cases       ENABLE ROW LEVEL SECURITY;
