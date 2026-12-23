CREATE OR REPLACE FUNCTION athletic_data.norm_person_name(raw text)
RETURNS text
LANGUAGE sql
IMMUTABLE
AS $$
    SELECT nullif(
        trim(
            regexp_replace(
                regexp_replace(
                    regexp_replace(lower(coalesce(raw, '')), '''', '', 'g'),
                    '[^a-z0-9]+', ' ', 'g'
                ),
                '\y(jr|sr|ii|iii|iv)\y', '', 'g'
            )
        ),
        ''
    );
$$;

CREATE OR REPLACE FUNCTION athletic_data.norm_school_name(raw text)
RETURNS text
LANGUAGE sql
IMMUTABLE
AS $$
    SELECT nullif(
        trim(
            regexp_replace(
                regexp_replace(
                    regexp_replace(
                        regexp_replace(
                            regexp_replace(lower(coalesce(raw, '')), '''', '', 'g'),
                            '[^a-z0-9]+', ' ', 'g'
                        ),
                        '\ysaint\y', 'st', 'g'
                    ),
                    '\ymount\y', 'mt', 'g'
                ),
                '\y(high school|senior high|sr high|high|hs|prep|preparatory|academy|charter|school|regional|unified|community|area|district|public|private|magnet|consolidated)\y',
                '',
                'g'
            )
        ),
        ''
    );
$$;

CREATE OR REPLACE FUNCTION athletic_data.us_state_code(raw text)
RETURNS text
LANGUAGE sql
IMMUTABLE
AS $$
    SELECT CASE upper(trim(coalesce(raw, '')))
        WHEN 'AL' THEN 'AL' WHEN 'ALABAMA' THEN 'AL'
        WHEN 'AK' THEN 'AK' WHEN 'ALASKA' THEN 'AK'
        WHEN 'AZ' THEN 'AZ' WHEN 'ARIZONA' THEN 'AZ'
        WHEN 'AR' THEN 'AR' WHEN 'ARKANSAS' THEN 'AR'
        WHEN 'CA' THEN 'CA' WHEN 'CALIFORNIA' THEN 'CA'
        WHEN 'CO' THEN 'CO' WHEN 'COLORADO' THEN 'CO'
        WHEN 'CT' THEN 'CT' WHEN 'CONNECTICUT' THEN 'CT'
        WHEN 'DE' THEN 'DE' WHEN 'DELAWARE' THEN 'DE'
        WHEN 'DC' THEN 'DC' WHEN 'DISTRICT OF COLUMBIA' THEN 'DC'
        WHEN 'FL' THEN 'FL' WHEN 'FLORIDA' THEN 'FL'
        WHEN 'GA' THEN 'GA' WHEN 'GEORGIA' THEN 'GA'
        WHEN 'HI' THEN 'HI' WHEN 'HAWAII' THEN 'HI'
        WHEN 'ID' THEN 'ID' WHEN 'IDAHO' THEN 'ID'
        WHEN 'IL' THEN 'IL' WHEN 'ILLINOIS' THEN 'IL'
        WHEN 'IN' THEN 'IN' WHEN 'INDIANA' THEN 'IN'
        WHEN 'IA' THEN 'IA' WHEN 'IOWA' THEN 'IA'
        WHEN 'KS' THEN 'KS' WHEN 'KANSAS' THEN 'KS'
        WHEN 'KY' THEN 'KY' WHEN 'KENTUCKY' THEN 'KY'
        WHEN 'LA' THEN 'LA' WHEN 'LOUISIANA' THEN 'LA'
        WHEN 'ME' THEN 'ME' WHEN 'MAINE' THEN 'ME'
        WHEN 'MD' THEN 'MD' WHEN 'MARYLAND' THEN 'MD'
        WHEN 'MA' THEN 'MA' WHEN 'MASSACHUSETTS' THEN 'MA'
        WHEN 'MI' THEN 'MI' WHEN 'MICHIGAN' THEN 'MI'
        WHEN 'MN' THEN 'MN' WHEN 'MINNESOTA' THEN 'MN'
        WHEN 'MS' THEN 'MS' WHEN 'MISSISSIPPI' THEN 'MS'
        WHEN 'MO' THEN 'MO' WHEN 'MISSOURI' THEN 'MO'
        WHEN 'MT' THEN 'MT' WHEN 'MONTANA' THEN 'MT'
        WHEN 'NE' THEN 'NE' WHEN 'NEBRASKA' THEN 'NE'
        WHEN 'NV' THEN 'NV' WHEN 'NEVADA' THEN 'NV'
        WHEN 'NH' THEN 'NH' WHEN 'NEW HAMPSHIRE' THEN 'NH'
        WHEN 'NJ' THEN 'NJ' WHEN 'NEW JERSEY' THEN 'NJ'
        WHEN 'NM' THEN 'NM' WHEN 'NEW MEXICO' THEN 'NM'
        WHEN 'NY' THEN 'NY' WHEN 'NEW YORK' THEN 'NY'
        WHEN 'NC' THEN 'NC' WHEN 'NORTH CAROLINA' THEN 'NC'
        WHEN 'ND' THEN 'ND' WHEN 'NORTH DAKOTA' THEN 'ND'
        WHEN 'OH' THEN 'OH' WHEN 'OHIO' THEN 'OH'
        WHEN 'OK' THEN 'OK' WHEN 'OKLAHOMA' THEN 'OK'
        WHEN 'OR' THEN 'OR' WHEN 'OREGON' THEN 'OR'
        WHEN 'PA' THEN 'PA' WHEN 'PENNSYLVANIA' THEN 'PA'
        WHEN 'RI' THEN 'RI' WHEN 'RHODE ISLAND' THEN 'RI'
        WHEN 'SC' THEN 'SC' WHEN 'SOUTH CAROLINA' THEN 'SC'
        WHEN 'SD' THEN 'SD' WHEN 'SOUTH DAKOTA' THEN 'SD'
        WHEN 'TN' THEN 'TN' WHEN 'TENNESSEE' THEN 'TN'
        WHEN 'TX' THEN 'TX' WHEN 'TEXAS' THEN 'TX'
        WHEN 'UT' THEN 'UT' WHEN 'UTAH' THEN 'UT'
        WHEN 'VT' THEN 'VT' WHEN 'VERMONT' THEN 'VT'
        WHEN 'VA' THEN 'VA' WHEN 'VIRGINIA' THEN 'VA'
        WHEN 'WA' THEN 'WA' WHEN 'WASHINGTON' THEN 'WA'
        WHEN 'WV' THEN 'WV' WHEN 'WEST VIRGINIA' THEN 'WV'
        WHEN 'WI' THEN 'WI' WHEN 'WISCONSIN' THEN 'WI'
        WHEN 'WY' THEN 'WY' WHEN 'WYOMING' THEN 'WY'
        ELSE NULL
    END;
$$;

CREATE TABLE IF NOT EXISTS athletic_data.slate_2028_inquiries (
    source_row_id integer PRIMARY KEY,
    person_first text,
    person_last text,
    person_email text,
    street text,
    city text,
    region text,
    postal text,
    sports_created_date text,
    sports_sport text,
    sports_rating text,
    origin_source_date text,
    origin_source text,
    school_name text,
    norm_first text,
    norm_last text,
    norm_full_name text,
    norm_school text,
    state_code text
);

CREATE INDEX IF NOT EXISTS idx_slate_2028_inq_full_name
    ON athletic_data.slate_2028_inquiries (norm_full_name);
CREATE INDEX IF NOT EXISTS idx_slate_2028_inq_state_last
    ON athletic_data.slate_2028_inquiries (state_code, norm_last);
CREATE INDEX IF NOT EXISTS idx_slate_2028_inq_state_first
    ON athletic_data.slate_2028_inquiries (state_code, norm_first);

CREATE TABLE IF NOT EXISTS athletic_data.slate_2028_candidates (
    source_row_id integer NOT NULL,
    athlete_id bigint NOT NULL,
    match_pass text NOT NULL,
    name_exact boolean NOT NULL DEFAULT false,
    first_sim real NOT NULL DEFAULT 0,
    last_sim real NOT NULL DEFAULT 0,
    school_sim real NOT NULL DEFAULT 0,
    school_substring boolean NOT NULL DEFAULT false,
    same_state boolean NOT NULL DEFAULT false,
    grad_year integer,
    athlete_name text,
    team_name text,
    team_city text,
    team_state text,
    sports text,
    perf_count integer NOT NULL DEFAULT 0,
    sample_prs text,
    candidate_rank integer NOT NULL DEFAULT 1,
    PRIMARY KEY (source_row_id, athlete_id)
);

CREATE INDEX IF NOT EXISTS idx_slate_2028_cand_row
    ON athletic_data.slate_2028_candidates (source_row_id, candidate_rank);

CREATE TABLE IF NOT EXISTS athletic_data.slate_2028_matches (
    source_row_id integer PRIMARY KEY,
    match_status text NOT NULL CHECK (match_status IN ('full_match', 'possible_match', 'no_match')),
    match_method text NOT NULL,
    athlete_id bigint,
    confidence real NOT NULL DEFAULT 0,
    reason text,
    adjudicated_at timestamptz NOT NULL DEFAULT now()
);

CREATE INDEX IF NOT EXISTS idx_slate_2028_matches_status
    ON athletic_data.slate_2028_matches (match_status);
CREATE INDEX IF NOT EXISTS idx_slate_2028_matches_athlete
    ON athletic_data.slate_2028_matches (athlete_id)
    WHERE athlete_id IS NOT NULL;

CREATE OR REPLACE FUNCTION athletic_data.build_slate_2028_candidates()
RETURNS TABLE(
    inquiries_total bigint,
    candidates_total bigint,
    auto_confirmed bigint,
    needs_llm bigint
)
LANGUAGE plpgsql
AS $$
DECLARE
    v_inquiries bigint;
    v_candidates bigint;
    v_auto bigint;
    v_llm bigint;
BEGIN
    CREATE TEMP TABLE _ath_pool ON COMMIT DROP AS
    WITH ath_prs AS (
        SELECT
            p.athlete_id,
            string_agg(DISTINCT p.sport, ',' ORDER BY p.sport) AS sports,
            count(*)::integer AS perf_count,
            (
                SELECT string_agg(ev_mark, '; ' ORDER BY sport, event_short)
                FROM (
                    SELECT DISTINCT ON (p2.sport, p2.event_short)
                        p2.sport,
                        p2.event_short,
                        upper(p2.sport) || ' ' || coalesce(p2.event_short, p2.event_name, '') || ': ' || coalesce(p2.mark_display, '') AS ev_mark
                    FROM athletic_data.performances p2
                    WHERE p2.athlete_id = p.athlete_id
                      AND p2.mark_display IS NOT NULL
                    ORDER BY p2.sport, p2.event_short, p2.sort_int ASC NULLS LAST
                ) top_ev
            ) AS sample_prs
        FROM athletic_data.performances p
        WHERE p.grad_year IN (2027, 2028, 2029)
           OR (p.grad_year IS NULL AND p.season_year >= 2024)
        GROUP BY p.athlete_id
    )
    SELECT
        a.athlete_id,
        a.athlete_name,
        athletic_data.norm_person_name(a.athlete_name) AS norm_full_name,
        split_part(athletic_data.norm_person_name(a.athlete_name), ' ', 1) AS norm_first,
        regexp_replace(athletic_data.norm_person_name(a.athlete_name), '^.* ', '') AS norm_last,
        coalesce(a.latest_team_name, t.team_name) AS team_name,
        athletic_data.norm_school_name(coalesce(a.latest_team_name, t.team_name)) AS norm_school,
        t.city AS team_city,
        coalesce(a.state, t.state) AS team_state,
        a.grad_year,
        coalesce(ap.sports, 'track/xc') AS sports,
        coalesce(ap.perf_count, 0) AS perf_count,
        ap.sample_prs
    FROM athletic_data.athletes a
    LEFT JOIN ath_prs ap ON ap.athlete_id = a.athlete_id
    LEFT JOIN athletic_data.teams t ON t.team_id = a.latest_team_id
    WHERE a.athlete_name IS NOT NULL
      AND (a.grad_year IN (2027, 2028, 2029) OR (a.grad_year IS NULL AND coalesce(a.last_season_year, 0) >= 2024));

    CREATE INDEX ON _ath_pool (norm_full_name);
    CREATE INDEX ON _ath_pool (team_state, norm_last);
    CREATE INDEX ON _ath_pool (team_state, norm_first);
    ANALYZE _ath_pool;

    TRUNCATE athletic_data.slate_2028_candidates;

    WITH pass1 AS (
        SELECT
            i.source_row_id,
            a.athlete_id,
            'exact_name'::text AS match_pass,
            true AS name_exact,
            1.0::real AS first_sim,
            1.0::real AS last_sim,
            coalesce(similarity(coalesce(i.norm_school, ''), coalesce(a.norm_school, '')), 0)::real AS school_sim,
            (
                i.norm_school IS NOT NULL
                AND a.norm_school IS NOT NULL
                AND length(i.norm_school) >= 3
                AND length(a.norm_school) >= 3
                AND (i.norm_school LIKE '%' || a.norm_school || '%' OR a.norm_school LIKE '%' || i.norm_school || '%')
            ) AS school_substring,
            (i.state_code IS NOT NULL AND a.team_state IS NOT NULL AND i.state_code = a.team_state) AS same_state,
            a.grad_year,
            a.athlete_name,
            a.team_name,
            a.team_city,
            a.team_state,
            a.sports,
            a.perf_count,
            a.sample_prs
        FROM athletic_data.slate_2028_inquiries i
        JOIN _ath_pool a ON a.norm_full_name = i.norm_full_name
        WHERE i.norm_full_name IS NOT NULL
    ),
    pass2 AS (
        SELECT
            i.source_row_id,
            a.athlete_id,
            'fuzzy_first_same_school'::text AS match_pass,
            (i.norm_full_name = a.norm_full_name) AS name_exact,
            similarity(coalesce(i.norm_first, ''), coalesce(a.norm_first, ''))::real AS first_sim,
            1.0::real AS last_sim,
            similarity(coalesce(i.norm_school, ''), coalesce(a.norm_school, ''))::real AS school_sim,
            (
                i.norm_school IS NOT NULL
                AND a.norm_school IS NOT NULL
                AND length(i.norm_school) >= 3
                AND length(a.norm_school) >= 3
                AND (i.norm_school LIKE '%' || a.norm_school || '%' OR a.norm_school LIKE '%' || i.norm_school || '%')
            ) AS school_substring,
            true AS same_state,
            a.grad_year,
            a.athlete_name,
            a.team_name,
            a.team_city,
            a.team_state,
            a.sports,
            a.perf_count,
            a.sample_prs
        FROM athletic_data.slate_2028_inquiries i
        JOIN _ath_pool a
          ON a.team_state = i.state_code
         AND a.norm_last = i.norm_last
        WHERE i.state_code IS NOT NULL
          AND i.norm_last IS NOT NULL
          AND i.norm_first IS NOT NULL
          AND i.norm_school IS NOT NULL
          AND a.norm_school IS NOT NULL
          AND i.norm_full_name <> a.norm_full_name
          AND (
              similarity(i.norm_school, a.norm_school) >= 0.45
              OR (length(i.norm_school) >= 4 AND length(a.norm_school) >= 4 AND (i.norm_school LIKE '%' || a.norm_school || '%' OR a.norm_school LIKE '%' || i.norm_school || '%'))
          )
          AND (
              similarity(i.norm_first, a.norm_first) >= 0.35
              OR left(i.norm_first, 2) = left(a.norm_first, 2)
          )
    ),
    pass2b AS (
        SELECT
            i.source_row_id,
            a.athlete_id,
            'fuzzy_first_blank_school'::text AS match_pass,
            false AS name_exact,
            similarity(coalesce(i.norm_first, ''), coalesce(a.norm_first, ''))::real AS first_sim,
            1.0::real AS last_sim,
            0.0::real AS school_sim,
            false AS school_substring,
            true AS same_state,
            a.grad_year,
            a.athlete_name,
            a.team_name,
            a.team_city,
            a.team_state,
            a.sports,
            a.perf_count,
            a.sample_prs
        FROM athletic_data.slate_2028_inquiries i
        JOIN _ath_pool a
          ON a.team_state = i.state_code
         AND a.norm_last = i.norm_last
        WHERE i.state_code IS NOT NULL
          AND i.norm_last IS NOT NULL
          AND i.norm_first IS NOT NULL
          AND i.norm_school IS NULL
          AND i.norm_full_name <> a.norm_full_name
          AND a.grad_year = 2028
          AND (
              a.norm_first = i.norm_first
              OR similarity(i.norm_first, a.norm_first) >= 0.45
              OR (length(i.norm_first) >= 3 AND a.norm_first LIKE i.norm_first || '%')
              OR (length(a.norm_first) >= 3 AND i.norm_first LIKE a.norm_first || '%')
          )
    ),
    pass3 AS (
        SELECT
            i.source_row_id,
            a.athlete_id,
            'fuzzy_last_same_school'::text AS match_pass,
            (i.norm_full_name = a.norm_full_name) AS name_exact,
            1.0::real AS first_sim,
            similarity(coalesce(i.norm_last, ''), coalesce(a.norm_last, ''))::real AS last_sim,
            similarity(coalesce(i.norm_school, ''), coalesce(a.norm_school, ''))::real AS school_sim,
            (
                i.norm_school IS NOT NULL
                AND a.norm_school IS NOT NULL
                AND length(i.norm_school) >= 3
                AND length(a.norm_school) >= 3
                AND (i.norm_school LIKE '%' || a.norm_school || '%' OR a.norm_school LIKE '%' || i.norm_school || '%')
            ) AS school_substring,
            true AS same_state,
            a.grad_year,
            a.athlete_name,
            a.team_name,
            a.team_city,
            a.team_state,
            a.sports,
            a.perf_count,
            a.sample_prs
        FROM athletic_data.slate_2028_inquiries i
        JOIN _ath_pool a
          ON a.team_state = i.state_code
         AND a.norm_first = i.norm_first
        WHERE i.state_code IS NOT NULL
          AND i.norm_first IS NOT NULL
          AND i.norm_last IS NOT NULL
          AND i.norm_school IS NOT NULL
          AND a.norm_school IS NOT NULL
          AND i.norm_full_name <> a.norm_full_name
          AND (
              similarity(i.norm_school, a.norm_school) >= 0.50
              OR (length(i.norm_school) >= 4 AND length(a.norm_school) >= 4 AND (i.norm_school LIKE '%' || a.norm_school || '%' OR a.norm_school LIKE '%' || i.norm_school || '%'))
          )
          AND (
              similarity(i.norm_last, a.norm_last) >= 0.45
              OR a.norm_last LIKE '%' || i.norm_last || '%'
              OR i.norm_last LIKE '%' || a.norm_last || '%'
          )
    ),
    combined AS (
        SELECT * FROM pass1
        UNION ALL
        SELECT * FROM pass2
        UNION ALL
        SELECT * FROM pass2b
        UNION ALL
        SELECT * FROM pass3
    ),
    dedup AS (
        SELECT DISTINCT ON (source_row_id, athlete_id)
            *
        FROM combined
        ORDER BY
            source_row_id,
            athlete_id,
            name_exact DESC,
            same_state DESC,
            school_substring DESC,
            school_sim DESC
    ),
    ranked AS (
        SELECT
            d.*,
            row_number() OVER (
                PARTITION BY d.source_row_id
                ORDER BY
                    (d.grad_year = 2028) DESC NULLS LAST,
                    d.same_state DESC,
                    d.school_substring DESC,
                    d.school_sim DESC,
                    d.name_exact DESC,
                    (d.first_sim + d.last_sim) DESC,
                    d.perf_count DESC,
                    d.athlete_id ASC
            )::integer AS candidate_rank
        FROM dedup d
    )
    INSERT INTO athletic_data.slate_2028_candidates (
        source_row_id, athlete_id, match_pass, name_exact, first_sim, last_sim,
        school_sim, school_substring, same_state, grad_year,
        athlete_name, team_name, team_city, team_state, sports, perf_count, sample_prs,
        candidate_rank
    )
    SELECT
        source_row_id, athlete_id, match_pass, name_exact, first_sim, last_sim,
        school_sim, school_substring, same_state, grad_year,
        athlete_name, team_name, team_city, team_state, sports, perf_count, sample_prs,
        candidate_rank
    FROM ranked
    WHERE candidate_rank <= 6;

    DELETE FROM athletic_data.slate_2028_matches
    WHERE match_method IN ('deterministic_exact', 'deterministic_state_school_mismatch');

    DELETE FROM athletic_data.slate_2028_matches m
    WHERE m.match_status = 'no_match'
      AND EXISTS (
          SELECT 1
          FROM athletic_data.slate_2028_candidates c
          JOIN athletic_data.athletes a ON a.athlete_id = c.athlete_id
          WHERE c.source_row_id = m.source_row_id
            AND (
                a.updated_at > m.adjudicated_at
                OR (c.same_state = true AND (c.school_substring = true OR c.school_sim >= 0.50))
            )
      );

    WITH auto_eligible AS (
        SELECT
            c.source_row_id,
            min(c.athlete_id) AS athlete_id,
            count(*) AS match_cnt,
            max(c.school_sim) AS max_school_sim,
            bool_or(c.school_substring) AS has_sub
        FROM athletic_data.slate_2028_candidates c
        WHERE c.name_exact = true
          AND c.grad_year = 2028
          AND c.same_state = true
          AND (c.school_substring = true OR c.school_sim >= 0.55)
        GROUP BY c.source_row_id
        HAVING count(*) = 1
    )
    INSERT INTO athletic_data.slate_2028_matches (
        source_row_id, match_status, match_method, athlete_id, confidence, reason
    )
    SELECT
        e.source_row_id,
        'full_match',
        'deterministic_exact',
        e.athlete_id,
        0.99,
        CASE
            WHEN e.has_sub THEN 'Exact name, Class of 2028, same state, and exact/substring school match'
            ELSE 'Exact name, Class of 2028, same state, and high school similarity (' || round(e.max_school_sim::numeric, 2)::text || ')'
        END
    FROM auto_eligible e
    ON CONFLICT (source_row_id) DO UPDATE SET
        match_status = EXCLUDED.match_status,
        match_method = EXCLUDED.match_method,
        athlete_id = EXCLUDED.athlete_id,
        confidence = EXCLUDED.confidence,
        reason = EXCLUDED.reason,
        adjudicated_at = now();

    INSERT INTO athletic_data.slate_2028_matches (
        source_row_id, match_status, match_method, athlete_id, confidence, reason
    )
    SELECT
        c.source_row_id,
        'no_match',
        'deterministic_state_school_mismatch',
        NULL,
        0.98,
        'Known different state and unrelated school name'
    FROM athletic_data.slate_2028_candidates c
    JOIN athletic_data.slate_2028_inquiries i ON i.source_row_id = c.source_row_id
    LEFT JOIN athletic_data.slate_2028_matches m ON m.source_row_id = c.source_row_id
    WHERE m.source_row_id IS NULL
    GROUP BY c.source_row_id, i.state_code
    HAVING i.state_code IS NOT NULL
       AND bool_and(
           c.team_state IS NOT NULL
           AND c.same_state = false
           AND c.school_substring = false
           AND c.school_sim < 0.35
       )
    ON CONFLICT (source_row_id) DO NOTHING;

    SELECT count(*) INTO v_inquiries FROM athletic_data.slate_2028_inquiries;
    SELECT count(*) INTO v_candidates FROM athletic_data.slate_2028_candidates;
    SELECT count(*) INTO v_auto FROM athletic_data.slate_2028_matches WHERE match_method = 'deterministic_exact';
    SELECT count(DISTINCT c.source_row_id) INTO v_llm
    FROM athletic_data.slate_2028_candidates c
    LEFT JOIN athletic_data.slate_2028_matches m ON m.source_row_id = c.source_row_id
    WHERE m.source_row_id IS NULL;

    RETURN QUERY SELECT v_inquiries, v_candidates, v_auto, v_llm;
END;
$$;
