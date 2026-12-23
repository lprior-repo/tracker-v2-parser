CREATE SCHEMA IF NOT EXISTS athletic_data;
CREATE EXTENSION IF NOT EXISTS pg_trgm;

DO $$
DECLARE
    v_name text;
BEGIN
    FOREACH v_name IN ARRAY ARRAY[
        'harvest_summary', 'athletes', 'team_meets', 'team_rosters',
        'teams', 'performances', 'athlete_prs', 'seasons', 'event_catalog'
    ]
    LOOP
        IF EXISTS (
            SELECT 1
            FROM pg_class c
            JOIN pg_namespace n ON n.oid = c.relnamespace
            WHERE n.nspname = 'athletic_data' AND c.relname = v_name AND c.relkind = 'v'
        ) THEN
            EXECUTE format('DROP VIEW athletic_data.%I CASCADE', v_name);
        END IF;
    END LOOP;
END
$$;

CREATE OR REPLACE FUNCTION athletic_data.parse_grade_id(p_text text)
RETURNS integer
LANGUAGE sql
IMMUTABLE
AS $$
    SELECT CASE lower(trim(coalesce(p_text, '')))
        WHEN '6' THEN 6
        WHEN '6th' THEN 6
        WHEN '6th grade' THEN 6
        WHEN '7' THEN 7
        WHEN '7th' THEN 7
        WHEN '7th grade' THEN 7
        WHEN '8' THEN 8
        WHEN '8th' THEN 8
        WHEN '8th grade' THEN 8
        WHEN '9' THEN 9
        WHEN '9th' THEN 9
        WHEN '9th grade' THEN 9
        WHEN '10' THEN 10
        WHEN '10th' THEN 10
        WHEN '10th grade' THEN 10
        WHEN '11' THEN 11
        WHEN '11th' THEN 11
        WHEN '11th grade' THEN 11
        WHEN '12' THEN 12
        WHEN '12th' THEN 12
        WHEN '12th grade' THEN 12
        WHEN 'fr' THEN 21
        WHEN 'freshman' THEN 21
        WHEN 'so' THEN 22
        WHEN 'sophomore' THEN 22
        WHEN 'jr' THEN 23
        WHEN 'junior' THEN 23
        WHEN 'sr' THEN 24
        WHEN 'senior' THEN 24
        ELSE NULL
    END;
$$;

CREATE OR REPLACE FUNCTION athletic_data.normalize_event_short(p_event text, p_distance numeric)
RETURNS text
LANGUAGE sql
IMMUTABLE
AS $$
    SELECT CASE lower(trim(coalesce(p_event, '')))
        WHEN '60 meters' THEN '60m'
        WHEN '100 meters' THEN '100m'
        WHEN '200 meters' THEN '200m'
        WHEN '400 meters' THEN '400m'
        WHEN '800 meters' THEN '800m'
        WHEN '1500 meters' THEN '1500m'
        WHEN '1600 meters' THEN '1600m'
        WHEN '1 mile' THEN '1mile'
        WHEN '3000 meters' THEN '3000m'
        WHEN '3200 meters' THEN '3200m'
        WHEN '2 miles' THEN '2mile'
        WHEN '5000 meters' THEN '5000m'
        WHEN '10,000 meters' THEN '10 km'
        WHEN '60m hurdles' THEN '60mh'
        WHEN '100m hurdles' THEN '100mh'
        WHEN '110m hurdles' THEN '110mh'
        WHEN '300m hurdles' THEN '300mh'
        WHEN '400m hurdles' THEN '400mh'
        WHEN '3000m steeplechase' THEN '3ksteeple'
        WHEN 'high jump' THEN 'hj'
        WHEN 'pole vault' THEN 'pv'
        WHEN 'long jump' THEN 'lj'
        WHEN 'triple jump' THEN 'tj'
        WHEN 'shot put' THEN 'shot'
        WHEN 'discus' THEN 'discus'
        WHEN 'hammer' THEN 'hammer'
        WHEN 'weight throw' THEN 'weight'
        WHEN 'javelin' THEN 'javelin'
        WHEN 'heptathlon' THEN 'heptathlon'
        WHEN 'decathlon' THEN 'decathlon'
        WHEN 'pentathlon (indoor)' THEN 'indoor pentathlon'
        WHEN 'pentathlon (outdoor)' THEN 'outdoor pentathlon'
        WHEN '' THEN CASE WHEN p_distance IS NOT NULL THEN round(p_distance)::bigint::text ELSE NULL END
        ELSE lower(trim(p_event))
    END;
$$;

CREATE OR REPLACE FUNCTION athletic_data.grade_label(p_grade_id integer)
RETURNS text
LANGUAGE sql
IMMUTABLE
AS $$
    SELECT CASE p_grade_id
        WHEN 6 THEN '6th'
        WHEN 7 THEN '7th'
        WHEN 8 THEN '8th'
        WHEN 9 THEN '9th'
        WHEN 10 THEN '10th'
        WHEN 11 THEN '11th'
        WHEN 12 THEN '12th'
        WHEN 21 THEN 'FR'
        WHEN 22 THEN 'SO'
        WHEN 23 THEN 'JR'
        WHEN 24 THEN 'SR'
        ELSE NULL
    END;
$$;

CREATE OR REPLACE FUNCTION athletic_data.grad_year(p_season_year integer, p_grade_id integer)
RETURNS integer
LANGUAGE sql
IMMUTABLE
AS $$
    SELECT CASE
        WHEN p_season_year IS NULL OR p_grade_id IS NULL THEN NULL
        WHEN p_grade_id BETWEEN 6 AND 12 THEN p_season_year + (12 - p_grade_id)
        WHEN p_grade_id BETWEEN 21 AND 24 THEN p_season_year + (24 - p_grade_id)
        ELSE NULL
    END;
$$;

CREATE OR REPLACE FUNCTION athletic_data.season_year_from_id(p_season_id integer)
RETURNS integer
LANGUAGE sql
IMMUTABLE
AS $$
    SELECT CASE
        WHEN p_season_id IS NULL THEN NULL
        WHEN p_season_id >= 10000 THEN p_season_id - 10000
        ELSE p_season_id
    END;
$$;

CREATE OR REPLACE FUNCTION athletic_data.event_category(p_discipline text, p_event_short text)
RETURNS text
LANGUAGE sql
IMMUTABLE
AS $$
    SELECT CASE
        WHEN lower(coalesce(p_discipline, '')) = 'crosscountry' THEN 'xc'
        WHEN lower(coalesce(p_event_short, '')) IN ('55m', '60m', '100m', '200m', '300m', '400m') THEN 'sprint'
        WHEN lower(coalesce(p_event_short, '')) IN ('800m', '1000m', '1500m', '1600m', '1mile', 'mile') THEN 'middle_distance'
        WHEN lower(coalesce(p_event_short, '')) IN ('3000m', '3200m', '2mile', '5000m', '10000m', '10 km', '118', '2ksteeple', '3ksteeple') THEN 'distance'
        WHEN lower(coalesce(p_event_short, '')) IN ('55mh', '60mh', '100mh', '110mh', '300mh', '400mh') THEN 'hurdles'
        WHEN lower(coalesce(p_event_short, '')) LIKE '4x%' OR lower(coalesce(p_event_short, '')) LIKE 'distmed%' OR lower(coalesce(p_event_short, '')) IN ('40', 'dmr', 'smr') THEN 'relay'
        WHEN lower(coalesce(p_event_short, '')) IN ('hj', 'pv', 'lj', 'tj') THEN 'jump'
        WHEN lower(coalesce(p_event_short, '')) IN ('shot', 'discus', 'hammer', 'weight', 'javelin') THEN 'throw'
        WHEN lower(coalesce(p_event_short, '')) IN ('pentathlon', 'indoor pentathlon', 'outdoor pentathlon', '127', 'heptathlon', 'decathlon') THEN 'multi'
        ELSE 'other'
    END;
$$;

CREATE TABLE IF NOT EXISTS athletic_data.sync_state (
    url text PRIMARY KEY,
    finished timestamptz,
    synced_at timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE IF NOT EXISTS athletic_data.teams (
    team_id bigint PRIMARY KEY,
    team_name text,
    mascot text,
    team_code text,
    level_code integer,
    competition_level text NOT NULL DEFAULT 'unknown',
    city text,
    state text,
    zip_code text,
    country text,
    region_id integer,
    address text,
    phone text,
    website text,
    first_season_year integer,
    last_season_year integer,
    updated_at timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE IF NOT EXISTS athletic_data.team_seasons (
    team_id bigint NOT NULL,
    sport text NOT NULL,
    season_id integer NOT NULL,
    season_year integer,
    is_indoor boolean NOT NULL DEFAULT false,
    team_name text,
    state text,
    roster_count integer NOT NULL DEFAULT 0,
    meet_count integer NOT NULL DEFAULT 0,
    not_found boolean NOT NULL DEFAULT false,
    source_url text,
    captured_at timestamptz,
    PRIMARY KEY (team_id, sport, season_id)
);

CREATE TABLE IF NOT EXISTS athletic_data.athletes (
    athlete_id bigint PRIMARY KEY,
    athlete_name text,
    athlete_handle text,
    gender text,
    competition_level text NOT NULL DEFAULT 'unknown',
    latest_team_id bigint,
    latest_team_name text,
    state text,
    country text,
    latest_season_year integer,
    latest_grade_id integer,
    latest_grade_label text,
    grad_year integer,
    first_season_year integer,
    last_season_year integer,
    updated_at timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE IF NOT EXISTS athletic_data.athlete_seasons (
    athlete_id bigint NOT NULL,
    team_id bigint NOT NULL,
    sport text NOT NULL,
    season_id integer NOT NULL,
    season_year integer,
    is_indoor boolean NOT NULL DEFAULT false,
    athlete_name text,
    gender text,
    team_name text,
    state text,
    grade_id integer,
    grade_label text,
    grad_year integer,
    competition_level text NOT NULL DEFAULT 'unknown',
    in_roster boolean NOT NULL DEFAULT false,
    has_ranked_performance boolean NOT NULL DEFAULT false,
    PRIMARY KEY (athlete_id, team_id, sport, season_id)
);

CREATE TABLE IF NOT EXISTS athletic_data.meets (
    meet_id bigint PRIMARY KEY,
    meet_name text,
    sport text,
    season_year integer,
    start_date timestamp,
    end_date timestamp,
    location_name text,
    location_city text,
    location_state text,
    has_results boolean NOT NULL DEFAULT false,
    updated_at timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE IF NOT EXISTS athletic_data.team_meets (
    team_id bigint NOT NULL,
    sport text NOT NULL,
    season_id integer NOT NULL,
    meet_id bigint NOT NULL,
    season_year integer,
    team_name text,
    team_state text,
    meet_name text,
    start_date timestamp,
    end_date timestamp,
    gender text,
    has_results boolean NOT NULL DEFAULT false,
    location_name text,
    location_city text,
    location_state text,
    source_url text,
    PRIMARY KEY (team_id, sport, season_id, meet_id)
);

CREATE TABLE IF NOT EXISTS athletic_data.performances (
    perf_key text PRIMARY KEY,
    result_id bigint,
    result_short_code text,
    competition_level text NOT NULL,
    discipline text NOT NULL,
    sport text NOT NULL,
    is_indoor boolean NOT NULL DEFAULT false,
    season_id integer,
    season_year integer,
    division_id bigint,
    gender text,
    event_id integer,
    event_short text,
    event_name text,
    event_category text,
    distance_m integer,
    athlete_id bigint,
    athlete_name text,
    athlete_handle text,
    age integer,
    grade_id integer,
    grade_label text,
    grad_year integer,
    team_id bigint,
    team_name text,
    state text,
    country text,
    mark_display text,
    mark_secondary text,
    sort_int bigint,
    wind numeric,
    is_fat boolean,
    is_personal_best boolean,
    round text,
    rank integer,
    meet_id bigint,
    meet_name text,
    result_date timestamp,
    source_kind text NOT NULL,
    source_url text NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_teams_state_name ON athletic_data.teams (state, team_name);
CREATE INDEX IF NOT EXISTS idx_teams_level_state ON athletic_data.teams (competition_level, state);
CREATE INDEX IF NOT EXISTS idx_teams_name_trgm ON athletic_data.teams USING gin (team_name gin_trgm_ops);

CREATE INDEX IF NOT EXISTS idx_team_seasons_year_sport_state ON athletic_data.team_seasons (season_year, sport, state);
CREATE INDEX IF NOT EXISTS idx_team_seasons_team_year ON athletic_data.team_seasons (team_id, season_year DESC);

CREATE INDEX IF NOT EXISTS idx_athletes_state_gender_grad ON athletic_data.athletes (state, gender, grad_year);
CREATE INDEX IF NOT EXISTS idx_athletes_team_gender ON athletic_data.athletes (latest_team_id, gender);
CREATE INDEX IF NOT EXISTS idx_athletes_level_gender_grad ON athletic_data.athletes (competition_level, gender, grad_year);
CREATE INDEX IF NOT EXISTS idx_athletes_name_trgm ON athletic_data.athletes USING gin (athlete_name gin_trgm_ops);

CREATE INDEX IF NOT EXISTS idx_athlete_seasons_team_year ON athletic_data.athlete_seasons (team_id, season_year, sport);
CREATE INDEX IF NOT EXISTS idx_athlete_seasons_athlete_year ON athletic_data.athlete_seasons (athlete_id, season_year DESC);
CREATE INDEX IF NOT EXISTS idx_athlete_seasons_state_year ON athletic_data.athlete_seasons (state, season_year, grade_id);

CREATE INDEX IF NOT EXISTS idx_meets_year_sport ON athletic_data.meets (season_year, sport);
CREATE INDEX IF NOT EXISTS idx_meets_state_date ON athletic_data.meets (location_state, start_date DESC);
CREATE INDEX IF NOT EXISTS idx_meets_name_trgm ON athletic_data.meets USING gin (meet_name gin_trgm_ops);

CREATE INDEX IF NOT EXISTS idx_team_meets_meet ON athletic_data.team_meets (meet_id);
CREATE INDEX IF NOT EXISTS idx_team_meets_team_year ON athletic_data.team_meets (team_id, season_year);

CREATE INDEX IF NOT EXISTS idx_perf_leaderboard ON athletic_data.performances (competition_level, sport, season_year, gender, event_short, sort_int);
CREATE INDEX IF NOT EXISTS idx_perf_state_leaderboard ON athletic_data.performances (state, competition_level, season_year, gender, event_short, sort_int);
CREATE INDEX IF NOT EXISTS idx_perf_grad_leaderboard ON athletic_data.performances (grad_year, gender, event_short, sort_int);
CREATE INDEX IF NOT EXISTS idx_perf_athlete ON athletic_data.performances (athlete_id, event_short, season_year);
CREATE INDEX IF NOT EXISTS idx_perf_team ON athletic_data.performances (team_id, season_year, sport, event_short);
CREATE INDEX IF NOT EXISTS idx_perf_meet ON athletic_data.performances (meet_id, event_short, gender) WHERE meet_id IS NOT NULL;
CREATE INDEX IF NOT EXISTS idx_perf_result_id ON athletic_data.performances (result_id) WHERE result_id IS NOT NULL;
CREATE INDEX IF NOT EXISTS idx_perf_athlete_name_trgm ON athletic_data.performances USING gin (athlete_name gin_trgm_ops);

CREATE OR REPLACE FUNCTION athletic_data.sync_all(p_batch_limit integer DEFAULT 50000)
RETURNS TABLE (
    pages_synced integer,
    performances_upserted integer,
    teams_upserted integer,
    athletes_upserted integer,
    meets_upserted integer
)
LANGUAGE plpgsql
AS $$
DECLARE
    v_pages integer := 0;
    v_perfs integer := 0;
    v_teams integer := 0;
    v_athletes integer := 0;
    v_meets integer := 0;
BEGIN
    CREATE TEMP TABLE _sync_batch ON COMMIT DROP AS
    SELECT bp.url, bp.state, bp.finished, bp.receipt
    FROM slate_athletic.browser_pages bp
    LEFT JOIN athletic_data.sync_state ss ON ss.url = bp.url
    WHERE bp.status = 'saved'
      AND (ss.url IS NULL OR bp.finished IS DISTINCT FROM ss.finished)
    ORDER BY bp.finished NULLS FIRST, bp.url
    LIMIT p_batch_limit;

    SELECT count(*) INTO v_pages FROM _sync_batch;
    IF v_pages = 0 THEN
        RETURN QUERY SELECT 0, 0, 0, 0, 0;
        RETURN;
    END IF;

    CREATE TEMP TABLE _batch_perfs ON COMMIT DROP AS
    WITH api_rows AS (
        SELECT
            CASE
                WHEN (r->>'IDResult') ~ '^[0-9]+$' THEN 'r:' || (r->>'IDResult')
                WHEN nullif(r->>'shortCode', '') IS NOT NULL THEN 'c:' || (r->>'shortCode')
                ELSE 'f:' || md5(
                    coalesce(r->>'AthleteID', '') || '|' ||
                    coalesce(r->>'SeasonID', '') || '|' ||
                    lower(coalesce(r->>'EventShort', split_part(split_part(bp.url, '/', 9), '?', 1))) || '|' ||
                    coalesce(r->>'display', r->>'SortInt', '') || '|' ||
                    coalesce(split_part(bp.url, '/', 7), '')
                )
            END AS perf_key,
            CASE WHEN (r->>'IDResult') ~ '^[0-9]+$' THEN (r->>'IDResult')::bigint END AS result_id,
            nullif(r->>'shortCode', '') AS result_short_code,
            CASE
                WHEN bp.state = 'NCAA_D3' THEN 'college_d3'
                WHEN (r->>'GradeID') ~ '^[0-9]+$' AND (r->>'GradeID')::integer BETWEEN 21 AND 24 THEN 'college'
                ELSE 'high_school'
            END AS competition_level,
            split_part(bp.url, '/', 4) AS discipline,
            CASE
                WHEN split_part(bp.url, '/', 4) = 'CrossCountry' THEN 'xc'
                WHEN (r->>'SeasonID') ~ '^[0-9]+$' AND (r->>'SeasonID')::integer >= 10000 THEN 'tfi'
                ELSE 'tfo'
            END AS sport,
            CASE
                WHEN (r->>'SeasonID') ~ '^[0-9]+$' AND (r->>'SeasonID')::integer >= 10000 THEN true
                ELSE false
            END AS is_indoor,
            CASE WHEN (r->>'SeasonID') ~ '^[0-9]+$' THEN (r->>'SeasonID')::integer END AS season_id,
            athletic_data.season_year_from_id(CASE WHEN (r->>'SeasonID') ~ '^[0-9]+$' THEN (r->>'SeasonID')::integer END) AS season_year,
            CASE WHEN split_part(bp.url, '/', 7) ~ '^[0-9]+$' THEN split_part(bp.url, '/', 7)::bigint END AS division_id,
            upper(nullif(split_part(bp.url, '/', 8), '')) AS gender,
            CASE WHEN (r->>'EventID') ~ '^[0-9]+$' THEN (r->>'EventID')::integer END AS event_id,
            lower(coalesce(nullif(r->>'EventShort', ''), split_part(split_part(bp.url, '/', 9), '?', 1))) AS event_short,
            coalesce(nullif(r->>'Event', ''), CASE WHEN (r->>'Distance') IS NOT NULL THEN (r->>'Distance') || 'm' END) AS event_name,
            CASE WHEN (r->>'Distance') ~ '^[0-9]+$' THEN (r->>'Distance')::integer END AS distance_m,
            CASE WHEN (r->>'AthleteID') ~ '^[0-9]+$' THEN (r->>'AthleteID')::bigint END AS athlete_id,
            nullif(r->>'AthleteName', '') AS athlete_name,
            nullif(r->>'Handle', '') AS athlete_handle,
            CASE WHEN (r->>'Age') ~ '^[0-9]+$' THEN (r->>'Age')::integer END AS age,
            CASE WHEN (r->>'GradeID') ~ '^[0-9]+$' THEN (r->>'GradeID')::integer END AS grade_id,
            CASE WHEN (r->>'TeamID') ~ '^[0-9]+$' THEN (r->>'TeamID')::bigint END AS team_id,
            nullif(r->>'TeamName', '') AS team_name,
            nullif(r->>'TeamMascot', '') AS team_mascot,
            nullif(r->>'State', '') AS state,
            nullif(r->>'Country', '') AS country,
            coalesce(
                nullif(r->>'display', ''),
                CASE
                    WHEN (r->>'SortInt') ~ '^[0-9]+$' THEN
                        ((r->>'SortInt')::bigint / 60000)::text
                        || ':'
                        || lpad((((r->>'SortInt')::bigint % 60000) / 1000)::text, 2, '0')
                        || '.'
                        || (((r->>'SortInt')::bigint % 1000) / 100)::text
                END
            ) AS mark_display,
            nullif(r->>'display_secondary', '') AS mark_secondary,
            CASE
                WHEN coalesce(r->>'SortIntCalc', r->>'SortInt') ~ '^-?[0-9]+$'
                    THEN coalesce(r->>'SortIntCalc', r->>'SortInt')::bigint
            END AS sort_int,
            CASE WHEN (r->>'Wind') ~ '^-?[0-9]+(\.[0-9]+)?$' THEN (r->>'Wind')::numeric END AS wind,
            CASE WHEN (r->>'FAT') IN ('1', 'true') THEN true WHEN (r->>'FAT') IN ('0', 'false') THEN false END AS is_fat,
            CASE WHEN (r->>'PersonalBest') IN ('1', 'true') THEN true WHEN (r->>'PersonalBest') IN ('0', 'false') THEN false END AS is_personal_best,
            nullif(r->>'Round', '') AS round,
            CASE WHEN (r->>'rank') ~ '^[0-9]+$' THEN (r->>'rank')::integer END AS rank,
            CASE WHEN (r->>'MeetID') ~ '^[0-9]+$' THEN (r->>'MeetID')::bigint END AS meet_id,
            nullif(r->>'MeetName', '') AS meet_name,
            CASE WHEN (r->>'ResultDate') ~ '^[0-9]{4}-[0-9]{2}-[0-9]{2}' THEN (r->>'ResultDate')::timestamp END AS result_date,
            'api_lane'::text AS source_kind,
            bp.url AS source_url,
            1 AS src_prio
        FROM _sync_batch bp
        CROSS JOIN LATERAL jsonb_array_elements(coalesce(bp.receipt->'rows', '[]'::jsonb)) AS r
        WHERE bp.url LIKE '%/rankings/list/%'
          AND jsonb_typeof(r) = 'object'
          AND coalesce((r->>'blurred')::boolean, false) = false
    ),
    legacy_rows AS (
        SELECT
            CASE
                WHEN nullif(regexp_replace(coalesce(m->>2, ''), '^.*/result/', ''), '') IS NOT NULL
                    THEN 'c:' || regexp_replace(m->>2, '^.*/result/', '')
                ELSE 'f:' || md5(
                    coalesce(r->>1, '') || '|' ||
                    coalesce(bp.receipt->>'season', '') || '|' ||
                    lower(split_part(split_part(bp.url, '/', 9), '?', 1)) || '|' ||
                    coalesce(m->>1, '') || '|' ||
                    coalesce(split_part(bp.url, '/', 7), '')
                )
            END AS perf_key,
            NULL::bigint AS result_id,
            nullif(regexp_replace(coalesce(m->>2, ''), '^.*/result/', ''), '') AS result_short_code,
            CASE WHEN bp.state = 'NCAA_D3' THEN 'college_d3' ELSE 'high_school' END AS competition_level,
            split_part(bp.url, '/', 4) AS discipline,
            CASE
                WHEN split_part(bp.url, '/', 4) = 'CrossCountry' THEN 'xc'
                WHEN lower(coalesce(bp.receipt->>'competition', '')) = 'indoor' THEN 'tfi'
                ELSE 'tfo'
            END AS sport,
            lower(coalesce(bp.receipt->>'competition', '')) = 'indoor' AS is_indoor,
            CASE
                WHEN (bp.receipt->>'season') ~ '^[0-9]+$' THEN
                    CASE
                        WHEN lower(coalesce(bp.receipt->>'competition', '')) = 'indoor'
                            THEN 10000 + (bp.receipt->>'season')::integer
                        ELSE (bp.receipt->>'season')::integer
                    END
            END AS season_id,
            CASE WHEN (bp.receipt->>'season') ~ '^[0-9]+$' THEN (bp.receipt->>'season')::integer END AS season_year,
            CASE WHEN split_part(bp.url, '/', 7) ~ '^[0-9]+$' THEN split_part(bp.url, '/', 7)::bigint END AS division_id,
            upper(nullif(split_part(bp.url, '/', 8), '')) AS gender,
            NULL::integer AS event_id,
            lower(split_part(split_part(bp.url, '/', 9), '?', 1)) AS event_short,
            nullif(trim(split_part(coalesce(bp.receipt->>'heading', ''), '|', 2)), '') AS event_name,
            NULL::integer AS distance_m,
            CASE WHEN (r->>1) ~ '^[0-9]+$' THEN (r->>1)::bigint END AS athlete_id,
            nullif(r->>0, '') AS athlete_name,
            NULL::text AS athlete_handle,
            NULL::integer AS age,
            CASE WHEN (r->>3) ~ '^[0-9]+$' THEN (r->>3)::integer END AS grade_id,
            CASE WHEN (r->>2) ~ '^[0-9]+$' THEN (r->>2)::bigint END AS team_id,
            nullif(r->>4, '') AS team_name,
            NULL::text AS team_mascot,
            CASE WHEN bp.state ~ '^[A-Z]{2}$' THEN bp.state END AS state,
            NULL::text AS country,
            nullif(m->>1, '') AS mark_display,
            NULL::text AS mark_secondary,
            NULL::bigint AS sort_int,
            NULL::numeric AS wind,
            NULL::boolean AS is_fat,
            NULL::boolean AS is_personal_best,
            NULL::text AS round,
            idx::integer AS rank,
            NULL::bigint AS meet_id,
            NULL::text AS meet_name,
            NULL::timestamp AS result_date,
            'browser_legacy'::text AS source_kind,
            bp.url AS source_url,
            2 AS src_prio
        FROM _sync_batch bp
        CROSS JOIN LATERAL jsonb_array_elements(coalesce(bp.receipt->'rows', '[]'::jsonb)) WITH ORDINALITY AS row_el(r, idx)
        LEFT JOIN LATERAL (
            SELECT mk
            FROM jsonb_array_elements(coalesce(bp.receipt->'marks', '[]'::jsonb)) WITH ORDINALITY AS mark_el(mk, m_idx)
            WHERE m_idx = idx
            LIMIT 1
        ) mark_match ON true
        CROSS JOIN LATERAL (SELECT mark_match.mk AS m) m_wrap
        WHERE bp.url LIKE '%/rankings/list/%'
          AND jsonb_typeof(r) = 'array'
    ),
    team_result_rows AS (
        SELECT
            CASE
                WHEN (r->>'IDResult') ~ '^[0-9]+$' THEN 'r:' || (r->>'IDResult')
                WHEN nullif(r->>'ShortCode', '') IS NOT NULL THEN 'c:' || (r->>'ShortCode')
                ELSE 'f:' || md5(
                    coalesce(r->>'IDAthlete', '') || '|' ||
                    coalesce(bp.receipt->'seasonInfo'->>'seasonId', bp.receipt->>'year', '') || '|' ||
                    coalesce(r->>'Event', r->>'Distance', '') || '|' ||
                    coalesce(r->>'Result', '') || '|' ||
                    coalesce(r->>'IDMeet', r->>'MeetID', '')
                )
            END AS perf_key,
            CASE WHEN (r->>'IDResult') ~ '^[0-9]+$' THEN (r->>'IDResult')::bigint END AS result_id,
            nullif(r->>'ShortCode', '') AS result_short_code,
            CASE
                WHEN bp.state = 'NCAA_D3' THEN 'college_d3'
                WHEN (bp.receipt->'team'->>'Level') = '8' THEN 'college'
                WHEN (bp.receipt->'team'->>'Level') = '2' THEN 'middle_school'
                WHEN (bp.receipt->'team'->>'Level') = '16' THEN 'club'
                ELSE 'high_school'
            END AS competition_level,
            CASE WHEN coalesce(bp.receipt->>'sport', '') = 'xc' THEN 'CrossCountry' ELSE 'TrackAndField' END AS discipline,
            coalesce(nullif(bp.receipt->>'sport', ''), 'tfo') AS sport,
            coalesce(bp.receipt->>'sport', '') = 'tfi' AS is_indoor,
            coalesce(
                CASE WHEN (bp.receipt->'seasonInfo'->>'seasonId') ~ '^[0-9]+$' THEN (bp.receipt->'seasonInfo'->>'seasonId')::integer END,
                CASE WHEN (bp.receipt->>'year') ~ '^[0-9]+$' THEN (bp.receipt->>'year')::integer END
            ) AS season_id,
            CASE WHEN (bp.receipt->>'year') ~ '^[0-9]+$' THEN (bp.receipt->>'year')::integer END AS season_year,
            NULL::bigint AS division_id,
            upper(nullif(coalesce(r->>'GenderID', r->>'Gender'), '')) AS gender,
            CASE WHEN (r->>'IDEvent') ~ '^[0-9]+$' THEN (r->>'IDEvent')::integer END AS event_id,
            athletic_data.normalize_event_short(
                r->>'Event',
                CASE WHEN (r->>'Distance') ~ '^[0-9]+(\.[0-9]+)?$' THEN (r->>'Distance')::numeric END
            ) AS event_short,
            coalesce(
                nullif(r->>'Event', ''),
                CASE WHEN (r->>'Distance') ~ '^[0-9]+(\.[0-9]+)?$' THEN round((r->>'Distance')::numeric)::bigint::text || 'm' END
            ) AS event_name,
            CASE WHEN (r->>'Distance') ~ '^[0-9]+(\.[0-9]+)?$' THEN round((r->>'Distance')::numeric)::integer END AS distance_m,
            CASE WHEN (r->>'IDAthlete') ~ '^[0-9]+$' THEN (r->>'IDAthlete')::bigint END AS athlete_id,
            nullif(trim(coalesce(r->>'FirstName', '') || ' ' || coalesce(r->>'LastName', '')), '') AS athlete_name,
            NULL::text AS athlete_handle,
            CASE WHEN (r->>'Age') ~ '^[0-9]+$' THEN (r->>'Age')::integer END AS age,
            athletic_data.parse_grade_id(coalesce(r->>'SingularGradeDesc', r->>'ShortDesc')) AS grade_id,
            coalesce(
                CASE WHEN (bp.receipt->'team'->>'IDTeam') ~ '^[0-9]+$' THEN (bp.receipt->'team'->>'IDTeam')::bigint END,
                CASE WHEN (bp.receipt->>'teamId') ~ '^[0-9]+$' THEN (bp.receipt->>'teamId')::bigint END
            ) AS team_id,
            nullif(bp.receipt->'team'->>'Name', '') AS team_name,
            NULL::text AS team_mascot,
            nullif(bp.receipt->'team'->>'State', '') AS state,
            nullif(bp.receipt->'team'->>'Country', '') AS country,
            nullif(r->>'Result', '') AS mark_display,
            NULL::text AS mark_secondary,
            CASE
                WHEN (r->>'SortInt') ~ '^-?[0-9]+$' THEN (r->>'SortInt')::bigint
                WHEN (r->>'SortValue') ~ '^-?[0-9]+(\.[0-9]+)?$' THEN round((r->>'SortValue')::numeric * 1000)::bigint
            END AS sort_int,
            CASE WHEN (r->>'Wind') ~ '^-?[0-9]+(\.[0-9]+)?$' THEN (r->>'Wind')::numeric END AS wind,
            CASE WHEN (r->>'FAT') IN ('1', 'true') THEN true WHEN (r->>'FAT') IN ('0', 'false') THEN false END AS is_fat,
            CASE
                WHEN coalesce(r->>'PersonalBest', r->>'PersonalRecord') IN ('1', 'true') THEN true
                WHEN coalesce(r->>'PersonalBest', r->>'PersonalRecord') IN ('0', 'false') THEN false
            END AS is_personal_best,
            nullif(r->>'Round', '') AS round,
            CASE WHEN (r->>'Place') ~ '^[0-9]+$' THEN (r->>'Place')::integer END AS rank,
            CASE WHEN coalesce(r->>'IDMeet', r->>'MeetID') ~ '^[0-9]+$' THEN coalesce(r->>'IDMeet', r->>'MeetID')::bigint END AS meet_id,
            coalesce(nullif(r->>'MeetName', ''), cal_match.meet_name) AS meet_name,
            coalesce(
                CASE WHEN (r->>'MeetDate') ~ '^[0-9]{4}-[0-9]{2}-[0-9]{2}' THEN (r->>'MeetDate')::timestamp END,
                cal_match.start_date
            ) AS result_date,
            'team_season'::text AS source_kind,
            bp.url AS source_url,
            2 AS src_prio
        FROM _sync_batch bp
        CROSS JOIN LATERAL jsonb_array_elements(coalesce(bp.receipt->'seasonResults', '[]'::jsonb)) AS r
        LEFT JOIN LATERAL (
            SELECT
                nullif(coalesce(c->>'Name', c->>'MeetName'), '') AS meet_name,
                CASE WHEN (c->>'StartDate') ~ '^[0-9]{4}-[0-9]{2}-[0-9]{2}' THEN (c->>'StartDate')::timestamp END AS start_date
            FROM jsonb_array_elements(coalesce(bp.receipt->'calendar', '[]'::jsonb)) AS c
            WHERE coalesce(c->>'MeetID', c->>'IDMeet') = coalesce(r->>'IDMeet', r->>'MeetID')
            LIMIT 1
        ) cal_match ON true
        WHERE bp.receipt->>'source' = 'athletic_api_team'
          AND jsonb_typeof(r) = 'object'
    ),
    team_relay_rows AS (
        SELECT
            CASE
                WHEN (r->>'IDResult') ~ '^[0-9]+$' THEN 'r:' || (r->>'IDResult')
                ELSE 'f:' || md5(
                    coalesce(bp.receipt->>'teamId', '') || '|' ||
                    coalesce(bp.receipt->'seasonInfo'->>'seasonId', bp.receipt->>'year', '') || '|' ||
                    coalesce(r->>'Event', '') || '|' ||
                    coalesce(r->>'Result', '') || '|' ||
                    coalesce(r->>'IDMeet', '') || '|' ||
                    coalesce(r->>'FirstName', '')
                )
            END AS perf_key,
            CASE WHEN (r->>'IDResult') ~ '^[0-9]+$' THEN (r->>'IDResult')::bigint END AS result_id,
            NULL::text AS result_short_code,
            CASE
                WHEN bp.state = 'NCAA_D3' THEN 'college_d3'
                WHEN (bp.receipt->'team'->>'Level') = '8' THEN 'college'
                WHEN (bp.receipt->'team'->>'Level') = '2' THEN 'middle_school'
                WHEN (bp.receipt->'team'->>'Level') = '16' THEN 'club'
                ELSE 'high_school'
            END AS competition_level,
            'TrackAndField'::text AS discipline,
            coalesce(nullif(bp.receipt->>'sport', ''), 'tfo') AS sport,
            coalesce(bp.receipt->>'sport', '') = 'tfi' AS is_indoor,
            coalesce(
                CASE WHEN (bp.receipt->'seasonInfo'->>'seasonId') ~ '^[0-9]+$' THEN (bp.receipt->'seasonInfo'->>'seasonId')::integer END,
                CASE WHEN (bp.receipt->>'year') ~ '^[0-9]+$' THEN (bp.receipt->>'year')::integer END
            ) AS season_id,
            CASE WHEN (bp.receipt->>'year') ~ '^[0-9]+$' THEN (bp.receipt->>'year')::integer END AS season_year,
            NULL::bigint AS division_id,
            upper(nullif(r->>'GenderID', '')) AS gender,
            CASE WHEN (r->>'IDEvent') ~ '^[0-9]+$' THEN (r->>'IDEvent')::integer END AS event_id,
            athletic_data.normalize_event_short(r->>'Event', NULL) AS event_short,
            nullif(r->>'Event', '') AS event_name,
            NULL::integer AS distance_m,
            NULL::bigint AS athlete_id,
            nullif(regexp_replace(coalesce(r->>'FirstName', ''), '<br\s*/?>', ', ', 'gi'), '') AS athlete_name,
            NULL::text AS athlete_handle,
            NULL::integer AS age,
            NULL::integer AS grade_id,
            coalesce(
                CASE WHEN (bp.receipt->'team'->>'IDTeam') ~ '^[0-9]+$' THEN (bp.receipt->'team'->>'IDTeam')::bigint END,
                CASE WHEN (bp.receipt->>'teamId') ~ '^[0-9]+$' THEN (bp.receipt->>'teamId')::bigint END
            ) AS team_id,
            nullif(bp.receipt->'team'->>'Name', '') AS team_name,
            NULL::text AS team_mascot,
            nullif(bp.receipt->'team'->>'State', '') AS state,
            nullif(bp.receipt->'team'->>'Country', '') AS country,
            nullif(r->>'Result', '') AS mark_display,
            NULL::text AS mark_secondary,
            CASE WHEN (r->>'SortInt') ~ '^-?[0-9]+$' THEN (r->>'SortInt')::bigint END AS sort_int,
            NULL::numeric AS wind,
            CASE WHEN (r->>'FAT') IN ('1', 'true') THEN true WHEN (r->>'FAT') IN ('0', 'false') THEN false END AS is_fat,
            NULL::boolean AS is_personal_best,
            nullif(r->>'Round', '') AS round,
            CASE WHEN (r->>'Place') ~ '^[0-9]+$' THEN (r->>'Place')::integer END AS rank,
            CASE WHEN (r->>'IDMeet') ~ '^[0-9]+$' THEN (r->>'IDMeet')::bigint END AS meet_id,
            nullif(r->>'MeetName', '') AS meet_name,
            CASE WHEN (r->>'MeetDate') ~ '^[0-9]{4}-[0-9]{2}-[0-9]{2}' THEN (r->>'MeetDate')::timestamp END AS result_date,
            'team_relay'::text AS source_kind,
            bp.url AS source_url,
            3 AS src_prio
        FROM _sync_batch bp
        CROSS JOIN LATERAL jsonb_array_elements(coalesce(bp.receipt->'relayResults', '[]'::jsonb)) AS r
        WHERE bp.receipt->>'source' = 'athletic_api_team'
          AND jsonb_typeof(r) = 'object'
    ),
    unioned AS (
        SELECT * FROM api_rows
        UNION ALL
        SELECT * FROM legacy_rows
        UNION ALL
        SELECT * FROM team_result_rows
        UNION ALL
        SELECT * FROM team_relay_rows
    )
    SELECT DISTINCT ON (perf_key)
        perf_key,
        result_id,
        result_short_code,
        competition_level,
        discipline,
        sport,
        is_indoor,
        season_id,
        season_year,
        division_id,
        gender,
        event_id,
        event_short,
        event_name,
        athletic_data.event_category(discipline, event_short) AS event_category,
        distance_m,
        athlete_id,
        athlete_name,
        athlete_handle,
        age,
        grade_id,
        athletic_data.grade_label(grade_id) AS grade_label,
        athletic_data.grad_year(season_year, grade_id) AS grad_year,
        team_id,
        team_name,
        team_mascot,
        state,
        country,
        mark_display,
        mark_secondary,
        sort_int,
        wind,
        is_fat,
        is_personal_best,
        round,
        rank,
        meet_id,
        meet_name,
        result_date,
        source_kind,
        source_url
    FROM unioned
    ORDER BY perf_key, src_prio, sort_int NULLS LAST;

    INSERT INTO athletic_data.performances (
        perf_key, result_id, result_short_code, competition_level, discipline, sport, is_indoor,
        season_id, season_year, division_id, gender, event_id, event_short, event_name, event_category,
        distance_m, athlete_id, athlete_name, athlete_handle, age, grade_id, grade_label, grad_year,
        team_id, team_name, state, country, mark_display, mark_secondary, sort_int, wind, is_fat,
        is_personal_best, round, rank, meet_id, meet_name, result_date, source_kind, source_url
    )
    SELECT
        perf_key, result_id, result_short_code, competition_level, discipline, sport, is_indoor,
        season_id, season_year, division_id, gender, event_id, event_short, event_name, event_category,
        distance_m, athlete_id, athlete_name, athlete_handle, age, grade_id, grade_label, grad_year,
        team_id, team_name, state, country, mark_display, mark_secondary, sort_int, wind, is_fat,
        is_personal_best, round, rank, meet_id, meet_name, result_date, source_kind, source_url
    FROM _batch_perfs
    ON CONFLICT (perf_key) DO UPDATE SET
        result_id = coalesce(EXCLUDED.result_id, athletic_data.performances.result_id),
        result_short_code = coalesce(EXCLUDED.result_short_code, athletic_data.performances.result_short_code),
        competition_level = CASE WHEN EXCLUDED.competition_level = 'college_d3' THEN 'college_d3' ELSE athletic_data.performances.competition_level END,
        season_id = coalesce(EXCLUDED.season_id, athletic_data.performances.season_id),
        season_year = coalesce(EXCLUDED.season_year, athletic_data.performances.season_year),
        event_id = coalesce(EXCLUDED.event_id, athletic_data.performances.event_id),
        event_name = coalesce(EXCLUDED.event_name, athletic_data.performances.event_name),
        athlete_handle = coalesce(EXCLUDED.athlete_handle, athletic_data.performances.athlete_handle),
        age = coalesce(EXCLUDED.age, athletic_data.performances.age),
        grade_id = coalesce(EXCLUDED.grade_id, athletic_data.performances.grade_id),
        grade_label = coalesce(EXCLUDED.grade_label, athletic_data.performances.grade_label),
        grad_year = coalesce(EXCLUDED.grad_year, athletic_data.performances.grad_year),
        state = coalesce(EXCLUDED.state, athletic_data.performances.state),
        country = coalesce(EXCLUDED.country, athletic_data.performances.country),
        mark_display = coalesce(EXCLUDED.mark_display, athletic_data.performances.mark_display),
        mark_secondary = coalesce(EXCLUDED.mark_secondary, athletic_data.performances.mark_secondary),
        sort_int = coalesce(EXCLUDED.sort_int, athletic_data.performances.sort_int),
        wind = coalesce(EXCLUDED.wind, athletic_data.performances.wind),
        is_fat = coalesce(EXCLUDED.is_fat, athletic_data.performances.is_fat),
        is_personal_best = coalesce(EXCLUDED.is_personal_best, athletic_data.performances.is_personal_best),
        round = coalesce(EXCLUDED.round, athletic_data.performances.round),
        meet_id = coalesce(EXCLUDED.meet_id, athletic_data.performances.meet_id),
        meet_name = coalesce(EXCLUDED.meet_name, athletic_data.performances.meet_name),
        result_date = coalesce(EXCLUDED.result_date, athletic_data.performances.result_date),
        source_kind = CASE WHEN EXCLUDED.source_kind = 'api_lane' THEN 'api_lane' ELSE athletic_data.performances.source_kind END;

    GET DIAGNOSTICS v_perfs = ROW_COUNT;

    INSERT INTO athletic_data.team_seasons (
        team_id, sport, season_id, season_year, is_indoor, team_name, state,
        roster_count, meet_count, not_found, source_url, captured_at
    )
    SELECT DISTINCT ON (team_id, sport, season_id)
        team_id, sport, season_id, season_year, is_indoor, team_name, state,
        roster_count, meet_count, not_found, source_url, captured_at
    FROM (
        SELECT
            coalesce(
                CASE WHEN (bp.receipt->'team'->>'IDTeam') ~ '^[0-9]+$' THEN (bp.receipt->'team'->>'IDTeam')::bigint END,
                CASE WHEN (bp.receipt->>'teamId') ~ '^[0-9]+$' THEN (bp.receipt->>'teamId')::bigint END
            ) AS team_id,
            coalesce(nullif(bp.receipt->>'sport', ''), 'tfo') AS sport,
            coalesce(
                CASE WHEN (bp.receipt->'seasonInfo'->>'seasonId') ~ '^[0-9]+$' THEN (bp.receipt->'seasonInfo'->>'seasonId')::integer END,
                CASE WHEN (bp.receipt->>'year') ~ '^[0-9]+$' THEN (bp.receipt->>'year')::integer END
            ) AS season_id,
            CASE WHEN (bp.receipt->>'year') ~ '^[0-9]+$' THEN (bp.receipt->>'year')::integer END AS season_year,
            coalesce(bp.receipt->>'sport', '') = 'tfi' AS is_indoor,
            nullif(bp.receipt->'team'->>'Name', '') AS team_name,
            nullif(bp.receipt->'team'->>'State', '') AS state,
            CASE WHEN (bp.receipt->>'athleteCount') ~ '^[0-9]+$' THEN (bp.receipt->>'athleteCount')::integer ELSE 0 END AS roster_count,
            CASE WHEN (bp.receipt->>'calendarCount') ~ '^[0-9]+$' THEN (bp.receipt->>'calendarCount')::integer ELSE 0 END AS meet_count,
            coalesce((bp.receipt->>'notFound')::boolean, false) AS not_found,
            bp.url AS source_url,
            bp.finished AS captured_at
        FROM _sync_batch bp
        WHERE bp.receipt->>'source' = 'athletic_api_team'
    ) ts
    WHERE team_id IS NOT NULL AND season_id IS NOT NULL
    ORDER BY team_id, sport, season_id, captured_at DESC NULLS LAST
    ON CONFLICT (team_id, sport, season_id) DO UPDATE SET
        team_name = coalesce(EXCLUDED.team_name, athletic_data.team_seasons.team_name),
        state = coalesce(EXCLUDED.state, athletic_data.team_seasons.state),
        roster_count = EXCLUDED.roster_count,
        meet_count = EXCLUDED.meet_count,
        not_found = EXCLUDED.not_found,
        source_url = EXCLUDED.source_url,
        captured_at = EXCLUDED.captured_at;

    INSERT INTO athletic_data.teams (
        team_id, team_name, mascot, team_code, level_code, competition_level,
        city, state, zip_code, country, region_id, address, phone, website,
        first_season_year, last_season_year, updated_at
    )
    SELECT DISTINCT ON (team_id)
        team_id, team_name, mascot, team_code, level_code, competition_level,
        city, state, zip_code, country, region_id, address, phone, website,
        first_season_year, last_season_year, now()
    FROM (
        SELECT
            coalesce(
                CASE WHEN (bp.receipt->'team'->>'IDTeam') ~ '^[0-9]+$' THEN (bp.receipt->'team'->>'IDTeam')::bigint END,
                CASE WHEN (bp.receipt->>'teamId') ~ '^[0-9]+$' THEN (bp.receipt->>'teamId')::bigint END
            ) AS team_id,
            nullif(bp.receipt->'team'->>'Name', '') AS team_name,
            NULL::text AS mascot,
            nullif(bp.receipt->'team'->>'TeamCode', '') AS team_code,
            CASE WHEN (bp.receipt->'team'->>'Level') ~ '^[0-9]+$' THEN (bp.receipt->'team'->>'Level')::integer END AS level_code,
            CASE
                WHEN (bp.receipt->'team'->>'Level') = '4' THEN 'high_school'
                WHEN (bp.receipt->'team'->>'Level') = '8' THEN 'college'
                WHEN (bp.receipt->'team'->>'Level') = '2' THEN 'middle_school'
                WHEN (bp.receipt->'team'->>'Level') = '16' THEN 'club'
                ELSE 'unknown'
            END AS competition_level,
            nullif(bp.receipt->'team'->>'City', '') AS city,
            nullif(bp.receipt->'team'->>'State', '') AS state,
            nullif(bp.receipt->'team'->>'ZipCode', '') AS zip_code,
            nullif(bp.receipt->'team'->>'Country', '') AS country,
            CASE WHEN (bp.receipt->'team'->>'RegionID') ~ '^[0-9]+$' THEN (bp.receipt->'team'->>'RegionID')::integer END AS region_id,
            nullif(bp.receipt->'team'->>'Address', '') AS address,
            nullif(bp.receipt->'team'->>'Phone', '') AS phone,
            nullif(bp.receipt->'team'->>'Website', '') AS website,
            CASE WHEN (bp.receipt->>'year') ~ '^[0-9]+$' THEN (bp.receipt->>'year')::integer END AS first_season_year,
            CASE WHEN (bp.receipt->>'year') ~ '^[0-9]+$' THEN (bp.receipt->>'year')::integer END AS last_season_year,
            1 AS prio
        FROM _sync_batch bp
        WHERE bp.receipt->>'source' = 'athletic_api_team'
          AND coalesce((bp.receipt->>'notFound')::boolean, false) = false
        UNION ALL
        SELECT
            team_id,
            max(team_name) AS team_name,
            max(team_mascot) AS mascot,
            NULL::text AS team_code,
            NULL::integer AS level_code,
            CASE
                WHEN bool_or(competition_level = 'college_d3') THEN 'college_d3'
                WHEN bool_or(competition_level = 'college') THEN 'college'
                ELSE 'high_school'
            END AS competition_level,
            NULL::text AS city,
            max(state) AS state,
            NULL::text AS zip_code,
            max(country) AS country,
            NULL::integer AS region_id,
            NULL::text AS address,
            NULL::text AS phone,
            NULL::text AS website,
            min(season_year) AS first_season_year,
            max(season_year) AS last_season_year,
            2 AS prio
        FROM _batch_perfs
        WHERE team_id IS NOT NULL
        GROUP BY team_id
    ) t
    WHERE team_id IS NOT NULL
    ORDER BY team_id, prio
    ON CONFLICT (team_id) DO UPDATE SET
        team_name = coalesce(EXCLUDED.team_name, athletic_data.teams.team_name),
        mascot = coalesce(EXCLUDED.mascot, athletic_data.teams.mascot),
        team_code = coalesce(EXCLUDED.team_code, athletic_data.teams.team_code),
        level_code = coalesce(EXCLUDED.level_code, athletic_data.teams.level_code),
        competition_level = CASE
            WHEN EXCLUDED.competition_level = 'college_d3' OR athletic_data.teams.competition_level = 'college_d3' THEN 'college_d3'
            WHEN EXCLUDED.competition_level <> 'unknown' THEN EXCLUDED.competition_level
            ELSE athletic_data.teams.competition_level
        END,
        city = coalesce(EXCLUDED.city, athletic_data.teams.city),
        state = coalesce(EXCLUDED.state, athletic_data.teams.state),
        zip_code = coalesce(EXCLUDED.zip_code, athletic_data.teams.zip_code),
        country = coalesce(EXCLUDED.country, athletic_data.teams.country),
        region_id = coalesce(EXCLUDED.region_id, athletic_data.teams.region_id),
        address = coalesce(EXCLUDED.address, athletic_data.teams.address),
        phone = coalesce(EXCLUDED.phone, athletic_data.teams.phone),
        website = coalesce(EXCLUDED.website, athletic_data.teams.website),
        first_season_year = least(athletic_data.teams.first_season_year, EXCLUDED.first_season_year),
        last_season_year = greatest(athletic_data.teams.last_season_year, EXCLUDED.last_season_year),
        updated_at = now();

    GET DIAGNOSTICS v_teams = ROW_COUNT;

    INSERT INTO athletic_data.team_meets (
        team_id, sport, season_id, meet_id, season_year, team_name, team_state,
        meet_name, start_date, end_date, gender, has_results,
        location_name, location_city, location_state, source_url
    )
    SELECT DISTINCT ON (team_id, sport, season_id, meet_id)
        team_id, sport, season_id, meet_id, season_year, team_name, team_state,
        meet_name, start_date, end_date, gender, has_results,
        location_name, location_city, location_state, source_url
    FROM (
        SELECT
            coalesce(
                CASE WHEN (bp.receipt->'team'->>'IDTeam') ~ '^[0-9]+$' THEN (bp.receipt->'team'->>'IDTeam')::bigint END,
                CASE WHEN (bp.receipt->>'teamId') ~ '^[0-9]+$' THEN (bp.receipt->>'teamId')::bigint END
            ) AS team_id,
            coalesce(nullif(bp.receipt->>'sport', ''), 'tfo') AS sport,
            coalesce(
                CASE WHEN (bp.receipt->'seasonInfo'->>'seasonId') ~ '^[0-9]+$' THEN (bp.receipt->'seasonInfo'->>'seasonId')::integer END,
                CASE WHEN (bp.receipt->>'year') ~ '^[0-9]+$' THEN (bp.receipt->>'year')::integer END
            ) AS season_id,
            CASE WHEN coalesce(c->>'MeetID', c->>'IDMeet') ~ '^[0-9]+$' THEN coalesce(c->>'MeetID', c->>'IDMeet')::bigint END AS meet_id,
            CASE WHEN (bp.receipt->>'year') ~ '^[0-9]+$' THEN (bp.receipt->>'year')::integer END AS season_year,
            nullif(bp.receipt->'team'->>'Name', '') AS team_name,
            nullif(bp.receipt->'team'->>'State', '') AS team_state,
            nullif(coalesce(c->>'Name', c->>'MeetName'), '') AS meet_name,
            CASE WHEN (c->>'StartDate') ~ '^[0-9]{4}-[0-9]{2}-[0-9]{2}' THEN (c->>'StartDate')::timestamp END AS start_date,
            CASE WHEN (c->>'EndDate') ~ '^[0-9]{4}-[0-9]{2}-[0-9]{2}' THEN (c->>'EndDate')::timestamp END AS end_date,
            nullif(c->>'Gender', '') AS gender,
            coalesce((c->>'MeetHasResults') = '1', false) AS has_results,
            nullif(c->'Location'->>'Name', '') AS location_name,
            nullif(c->'Location'->>'City', '') AS location_city,
            nullif(c->'Location'->>'State', '') AS location_state,
            bp.url AS source_url
        FROM _sync_batch bp
        CROSS JOIN LATERAL jsonb_array_elements(coalesce(bp.receipt->'calendar', '[]'::jsonb)) AS c
        WHERE bp.receipt->>'source' = 'athletic_api_team'
          AND jsonb_typeof(c) = 'object'
    ) tm
    WHERE team_id IS NOT NULL AND season_id IS NOT NULL AND meet_id IS NOT NULL
    ORDER BY team_id, sport, season_id, meet_id
    ON CONFLICT (team_id, sport, season_id, meet_id) DO UPDATE SET
        meet_name = coalesce(EXCLUDED.meet_name, athletic_data.team_meets.meet_name),
        start_date = coalesce(EXCLUDED.start_date, athletic_data.team_meets.start_date),
        end_date = coalesce(EXCLUDED.end_date, athletic_data.team_meets.end_date),
        has_results = EXCLUDED.has_results OR athletic_data.team_meets.has_results,
        location_name = coalesce(EXCLUDED.location_name, athletic_data.team_meets.location_name),
        location_city = coalesce(EXCLUDED.location_city, athletic_data.team_meets.location_city),
        location_state = coalesce(EXCLUDED.location_state, athletic_data.team_meets.location_state);

    INSERT INTO athletic_data.meets (
        meet_id, meet_name, sport, season_year, start_date, end_date,
        location_name, location_city, location_state, has_results, updated_at
    )
    SELECT DISTINCT ON (meet_id)
        meet_id, meet_name, sport, season_year, start_date, end_date,
        location_name, location_city, location_state, has_results, now()
    FROM (
        SELECT
            CASE WHEN coalesce(c->>'MeetID', c->>'IDMeet') ~ '^[0-9]+$' THEN coalesce(c->>'MeetID', c->>'IDMeet')::bigint END AS meet_id,
            nullif(coalesce(c->>'Name', c->>'MeetName'), '') AS meet_name,
            coalesce(nullif(bp.receipt->>'sport', ''), 'tfo') AS sport,
            CASE WHEN (bp.receipt->>'year') ~ '^[0-9]+$' THEN (bp.receipt->>'year')::integer END AS season_year,
            CASE WHEN (c->>'StartDate') ~ '^[0-9]{4}-[0-9]{2}-[0-9]{2}' THEN (c->>'StartDate')::timestamp END AS start_date,
            CASE WHEN (c->>'EndDate') ~ '^[0-9]{4}-[0-9]{2}-[0-9]{2}' THEN (c->>'EndDate')::timestamp END AS end_date,
            nullif(c->'Location'->>'Name', '') AS location_name,
            nullif(c->'Location'->>'City', '') AS location_city,
            nullif(c->'Location'->>'State', '') AS location_state,
            coalesce((c->>'MeetHasResults') = '1', false) AS has_results,
            1 AS prio
        FROM _sync_batch bp
        CROSS JOIN LATERAL jsonb_array_elements(coalesce(bp.receipt->'calendar', '[]'::jsonb)) AS c
        WHERE bp.receipt->>'source' = 'athletic_api_team'
          AND jsonb_typeof(c) = 'object'
        UNION ALL
        SELECT
            meet_id,
            max(meet_name) AS meet_name,
            max(sport) AS sport,
            max(season_year) AS season_year,
            min(result_date) AS start_date,
            max(result_date) AS end_date,
            NULL::text AS location_name,
            NULL::text AS location_city,
            NULL::text AS location_state,
            true AS has_results,
            2 AS prio
        FROM _batch_perfs
        WHERE meet_id IS NOT NULL
        GROUP BY meet_id
    ) m
    WHERE meet_id IS NOT NULL
    ORDER BY meet_id, prio
    ON CONFLICT (meet_id) DO UPDATE SET
        meet_name = coalesce(EXCLUDED.meet_name, athletic_data.meets.meet_name),
        sport = coalesce(EXCLUDED.sport, athletic_data.meets.sport),
        season_year = coalesce(EXCLUDED.season_year, athletic_data.meets.season_year),
        start_date = coalesce(EXCLUDED.start_date, athletic_data.meets.start_date),
        end_date = coalesce(EXCLUDED.end_date, athletic_data.meets.end_date),
        location_name = coalesce(EXCLUDED.location_name, athletic_data.meets.location_name),
        location_city = coalesce(EXCLUDED.location_city, athletic_data.meets.location_city),
        location_state = coalesce(EXCLUDED.location_state, athletic_data.meets.location_state),
        has_results = EXCLUDED.has_results OR athletic_data.meets.has_results,
        updated_at = now();

    GET DIAGNOSTICS v_meets = ROW_COUNT;

    INSERT INTO athletic_data.athlete_seasons (
        athlete_id, team_id, sport, season_id, season_year, is_indoor,
        athlete_name, gender, team_name, state, grade_id, grade_label, grad_year,
        competition_level, in_roster, has_ranked_performance
    )
    SELECT DISTINCT ON (athlete_id, team_id, sport, season_id)
        athlete_id, team_id, sport, season_id, season_year, is_indoor,
        athlete_name, gender, team_name, state, grade_id, grade_label, grad_year,
        competition_level, in_roster, has_ranked_performance
    FROM (
        SELECT
            athlete_id,
            team_id,
            sport,
            season_id,
            max(season_year) AS season_year,
            bool_or(is_indoor) AS is_indoor,
            max(athlete_name) AS athlete_name,
            max(gender) AS gender,
            max(team_name) AS team_name,
            max(state) AS state,
            max(grade_id) AS grade_id,
            max(grade_label) AS grade_label,
            max(grad_year) AS grad_year,
            CASE
                WHEN bool_or(competition_level = 'college_d3') THEN 'college_d3'
                WHEN bool_or(competition_level = 'college') THEN 'college'
                ELSE 'high_school'
            END AS competition_level,
            false AS in_roster,
            true AS has_ranked_performance,
            1 AS prio
        FROM _batch_perfs
        WHERE athlete_id IS NOT NULL AND team_id IS NOT NULL AND season_id IS NOT NULL
        GROUP BY athlete_id, team_id, sport, season_id
        UNION ALL
        SELECT
            CASE WHEN (a->>'ID') ~ '^[0-9]+$' THEN (a->>'ID')::bigint END AS athlete_id,
            coalesce(
                CASE WHEN (bp.receipt->'team'->>'IDTeam') ~ '^[0-9]+$' THEN (bp.receipt->'team'->>'IDTeam')::bigint END,
                CASE WHEN (bp.receipt->>'teamId') ~ '^[0-9]+$' THEN (bp.receipt->>'teamId')::bigint END
            ) AS team_id,
            coalesce(nullif(bp.receipt->>'sport', ''), 'tfo') AS sport,
            coalesce(
                CASE WHEN (bp.receipt->'seasonInfo'->>'seasonId') ~ '^[0-9]+$' THEN (bp.receipt->'seasonInfo'->>'seasonId')::integer END,
                CASE WHEN (bp.receipt->>'year') ~ '^[0-9]+$' THEN (bp.receipt->>'year')::integer END
            ) AS season_id,
            CASE WHEN (bp.receipt->>'year') ~ '^[0-9]+$' THEN (bp.receipt->>'year')::integer END AS season_year,
            coalesce(bp.receipt->>'sport', '') = 'tfi' AS is_indoor,
            nullif(a->>'Name', '') AS athlete_name,
            upper(nullif(a->>'Gender', '')) AS gender,
            nullif(bp.receipt->'team'->>'Name', '') AS team_name,
            nullif(bp.receipt->'team'->>'State', '') AS state,
            NULL::integer AS grade_id,
            NULL::text AS grade_label,
            NULL::integer AS grad_year,
            CASE
                WHEN (bp.receipt->'team'->>'Level') = '4' THEN 'high_school'
                WHEN (bp.receipt->'team'->>'Level') = '8' THEN 'college'
                ELSE 'unknown'
            END AS competition_level,
            true AS in_roster,
            false AS has_ranked_performance,
            2 AS prio
        FROM _sync_batch bp
        CROSS JOIN LATERAL jsonb_array_elements(coalesce(bp.receipt->'athletes', '[]'::jsonb)) AS a
        WHERE bp.receipt->>'source' = 'athletic_api_team'
          AND jsonb_typeof(a) = 'object'
    ) x
    WHERE athlete_id IS NOT NULL AND team_id IS NOT NULL AND season_id IS NOT NULL
    ORDER BY athlete_id, team_id, sport, season_id, prio
    ON CONFLICT (athlete_id, team_id, sport, season_id) DO UPDATE SET
        athlete_name = coalesce(EXCLUDED.athlete_name, athletic_data.athlete_seasons.athlete_name),
        gender = coalesce(EXCLUDED.gender, athletic_data.athlete_seasons.gender),
        team_name = coalesce(EXCLUDED.team_name, athletic_data.athlete_seasons.team_name),
        state = coalesce(EXCLUDED.state, athletic_data.athlete_seasons.state),
        grade_id = coalesce(EXCLUDED.grade_id, athletic_data.athlete_seasons.grade_id),
        grade_label = coalesce(EXCLUDED.grade_label, athletic_data.athlete_seasons.grade_label),
        grad_year = coalesce(EXCLUDED.grad_year, athletic_data.athlete_seasons.grad_year),
        competition_level = CASE
            WHEN EXCLUDED.competition_level = 'college_d3' OR athletic_data.athlete_seasons.competition_level = 'college_d3' THEN 'college_d3'
            WHEN EXCLUDED.competition_level <> 'unknown' THEN EXCLUDED.competition_level
            ELSE athletic_data.athlete_seasons.competition_level
        END,
        in_roster = athletic_data.athlete_seasons.in_roster OR EXCLUDED.in_roster,
        has_ranked_performance = athletic_data.athlete_seasons.has_ranked_performance OR EXCLUDED.has_ranked_performance;

    INSERT INTO athletic_data.athletes (
        athlete_id, athlete_name, athlete_handle, gender, competition_level,
        latest_team_id, latest_team_name, state, country,
        latest_season_year, latest_grade_id, latest_grade_label, grad_year,
        first_season_year, last_season_year, updated_at
    )
    SELECT DISTINCT ON (athlete_id)
        athlete_id, athlete_name, athlete_handle, gender, competition_level,
        team_id, team_name, state, country,
        season_year, grade_id, grade_label, grad_year,
        season_year, season_year, now()
    FROM (
        SELECT
            athlete_id, athlete_name, athlete_handle, gender, competition_level,
            team_id, team_name, state, country,
            season_year, grade_id, grade_label, grad_year,
            1 AS prio
        FROM _batch_perfs
        WHERE athlete_id IS NOT NULL
        UNION ALL
        SELECT
            CASE WHEN (a->>'ID') ~ '^[0-9]+$' THEN (a->>'ID')::bigint END AS athlete_id,
            nullif(a->>'Name', '') AS athlete_name,
            NULL::text AS athlete_handle,
            upper(nullif(a->>'Gender', '')) AS gender,
            CASE
                WHEN (bp.receipt->'team'->>'Level') = '4' THEN 'high_school'
                WHEN (bp.receipt->'team'->>'Level') = '8' THEN 'college'
                ELSE 'unknown'
            END AS competition_level,
            coalesce(
                CASE WHEN (bp.receipt->'team'->>'IDTeam') ~ '^[0-9]+$' THEN (bp.receipt->'team'->>'IDTeam')::bigint END,
                CASE WHEN (bp.receipt->>'teamId') ~ '^[0-9]+$' THEN (bp.receipt->>'teamId')::bigint END
            ) AS team_id,
            nullif(bp.receipt->'team'->>'Name', '') AS team_name,
            nullif(bp.receipt->'team'->>'State', '') AS state,
            nullif(bp.receipt->'team'->>'Country', '') AS country,
            CASE WHEN (bp.receipt->>'year') ~ '^[0-9]+$' THEN (bp.receipt->>'year')::integer END AS season_year,
            NULL::integer AS grade_id,
            NULL::text AS grade_label,
            NULL::integer AS grad_year,
            2 AS prio
        FROM _sync_batch bp
        CROSS JOIN LATERAL jsonb_array_elements(coalesce(bp.receipt->'athletes', '[]'::jsonb)) AS a
        WHERE bp.receipt->>'source' = 'athletic_api_team'
          AND jsonb_typeof(a) = 'object'
    ) ath
    WHERE athlete_id IS NOT NULL
    ORDER BY athlete_id, prio, season_year DESC NULLS LAST, grade_id DESC NULLS LAST
    ON CONFLICT (athlete_id) DO UPDATE SET
        athlete_name = coalesce(EXCLUDED.athlete_name, athletic_data.athletes.athlete_name),
        athlete_handle = coalesce(EXCLUDED.athlete_handle, athletic_data.athletes.athlete_handle),
        gender = coalesce(EXCLUDED.gender, athletic_data.athletes.gender),
        competition_level = CASE
            WHEN EXCLUDED.competition_level = 'college_d3' OR athletic_data.athletes.competition_level = 'college_d3' THEN 'college_d3'
            WHEN EXCLUDED.competition_level <> 'unknown' THEN EXCLUDED.competition_level
            ELSE athletic_data.athletes.competition_level
        END,
        latest_team_id = CASE
            WHEN coalesce(EXCLUDED.latest_season_year, 0) >= coalesce(athletic_data.athletes.latest_season_year, 0)
                THEN coalesce(EXCLUDED.latest_team_id, athletic_data.athletes.latest_team_id)
            ELSE athletic_data.athletes.latest_team_id
        END,
        latest_team_name = CASE
            WHEN coalesce(EXCLUDED.latest_season_year, 0) >= coalesce(athletic_data.athletes.latest_season_year, 0)
                THEN coalesce(EXCLUDED.latest_team_name, athletic_data.athletes.latest_team_name)
            ELSE athletic_data.athletes.latest_team_name
        END,
        state = coalesce(EXCLUDED.state, athletic_data.athletes.state),
        country = coalesce(EXCLUDED.country, athletic_data.athletes.country),
        latest_season_year = greatest(athletic_data.athletes.latest_season_year, EXCLUDED.latest_season_year),
        latest_grade_id = CASE
            WHEN coalesce(EXCLUDED.latest_season_year, 0) >= coalesce(athletic_data.athletes.latest_season_year, 0)
                THEN coalesce(EXCLUDED.latest_grade_id, athletic_data.athletes.latest_grade_id)
            ELSE athletic_data.athletes.latest_grade_id
        END,
        latest_grade_label = CASE
            WHEN coalesce(EXCLUDED.latest_season_year, 0) >= coalesce(athletic_data.athletes.latest_season_year, 0)
                THEN coalesce(EXCLUDED.latest_grade_label, athletic_data.athletes.latest_grade_label)
            ELSE athletic_data.athletes.latest_grade_label
        END,
        grad_year = coalesce(EXCLUDED.grad_year, athletic_data.athletes.grad_year),
        first_season_year = least(athletic_data.athletes.first_season_year, EXCLUDED.first_season_year),
        last_season_year = greatest(athletic_data.athletes.last_season_year, EXCLUDED.last_season_year),
        updated_at = now();

    GET DIAGNOSTICS v_athletes = ROW_COUNT;

    INSERT INTO athletic_data.sync_state (url, finished, synced_at)
    SELECT url, finished, now()
    FROM _sync_batch
    ON CONFLICT (url) DO UPDATE SET
        finished = EXCLUDED.finished,
        synced_at = now();

    RETURN QUERY SELECT v_pages, v_perfs, v_teams, v_athletes, v_meets;
END;
$$;

CREATE OR REPLACE VIEW athletic_data.athlete_prs AS
SELECT DISTINCT ON (athlete_id, sport, event_short)
    athlete_id,
    athlete_name,
    gender,
    competition_level,
    sport,
    is_indoor,
    event_short,
    event_name,
    event_category,
    mark_display AS pr_mark,
    sort_int,
    wind,
    is_fat,
    season_year,
    grade_label,
    grad_year,
    team_id,
    team_name,
    state,
    meet_id,
    meet_name,
    result_date,
    result_id
FROM athletic_data.performances
WHERE athlete_id IS NOT NULL
  AND event_short IS NOT NULL
ORDER BY athlete_id, sport, event_short, sort_int ASC NULLS LAST, result_date DESC NULLS LAST;

CREATE OR REPLACE VIEW athletic_data.seasons AS
SELECT
    competition_level,
    sport,
    season_year,
    count(*) AS performances,
    count(DISTINCT athlete_id) AS athletes,
    count(DISTINCT team_id) AS teams,
    count(DISTINCT event_short) AS events,
    count(DISTINCT meet_id) AS meets
FROM athletic_data.performances
WHERE season_year IS NOT NULL
GROUP BY competition_level, sport, season_year
ORDER BY competition_level, season_year DESC, sport;

CREATE OR REPLACE VIEW athletic_data.event_catalog AS
SELECT
    sport,
    event_category,
    event_short,
    max(event_name) AS event_name,
    count(*) AS performances,
    count(DISTINCT athlete_id) AS athletes,
    min(season_year) AS first_season_year,
    max(season_year) AS last_season_year
FROM athletic_data.performances
WHERE event_short IS NOT NULL
GROUP BY sport, event_category, event_short
ORDER BY sport, performances DESC;

CREATE OR REPLACE VIEW athletic_data.harvest_summary AS
SELECT
    count(*) FILTER (WHERE bp.status = 'saved') AS raw_saved_pages,
    count(*) FILTER (WHERE bp.status = 'saved' AND bp.url LIKE '%/rankings/list/%' AND coalesce(bp.state, '') <> 'NCAA_D3') AS raw_saved_hs_rankings,
    count(*) FILTER (WHERE bp.status = 'saved' AND bp.url LIKE '%/team/%') AS raw_saved_teams,
    count(*) FILTER (WHERE bp.status = 'saved' AND bp.state = 'NCAA_D3') AS raw_saved_ncaa_d3,
    count(*) FILTER (WHERE bp.status = 'pending' AND bp.url LIKE '%/rankings/list/%' AND coalesce(bp.state, '') <> 'NCAA_D3') AS pending_hs_rankings,
    count(*) FILTER (WHERE bp.status = 'pending' AND bp.url LIKE '%/team/%') AS pending_hs_teams,
    count(*) FILTER (WHERE bp.status = 'pending' AND bp.state = 'NCAA_D3') AS pending_ncaa_d3,
    (SELECT count(*) FROM athletic_data.sync_state) AS synced_pages,
    (SELECT count(*) FROM athletic_data.performances) AS total_performances,
    (SELECT count(*) FROM athletic_data.athletes) AS total_athletes,
    (SELECT count(*) FROM athletic_data.teams) AS total_teams,
    (SELECT count(*) FROM athletic_data.meets) AS total_meets,
    max(bp.finished) AS last_saved_at
FROM slate_athletic.browser_pages bp;

COMMENT ON SCHEMA athletic_data IS 'Normalized, indexed Athletic.net dataset (high school + NCAA D3) synced from slate_athletic.browser_pages. Run SELECT * FROM athletic_data.sync_all(); to pull newly scraped pages.';
COMMENT ON TABLE athletic_data.performances IS 'Deduplicated track, field, and cross country performances. Use sort_int ASC for best-first ordering across ALL events (track, field, multi, XC).';
COMMENT ON COLUMN athletic_data.performances.sort_int IS 'Athletic.net canonical numeric sort key: LOWER is ALWAYS better across track, field, multi, and XC.';
COMMENT ON COLUMN athletic_data.performances.competition_level IS 'high_school, college_d3, or college.';
COMMENT ON COLUMN athletic_data.performances.sport IS 'tfo (outdoor track), tfi (indoor track), or xc (cross country).';
COMMENT ON COLUMN athletic_data.performances.event_short IS 'Normalized lowercase event code (e.g. 100m, 1600m, 5000m, hj, lj, shot, discus, 110mh). See athletic_data.event_catalog.';
COMMENT ON COLUMN athletic_data.performances.grade_label IS '9th/10th/11th/12th for high school; FR/SO/JR/SR for college.';
COMMENT ON TABLE athletic_data.athletes IS 'Master directory of unique athletes (PK athlete_id) with latest team, state, grade, and computed grad_year.';
COMMENT ON TABLE athletic_data.athlete_seasons IS 'Bridge table of every (athlete_id, team_id, sport, season_id) from both rankings and team rosters.';
COMMENT ON TABLE athletic_data.teams IS 'Master directory of unique teams/schools (PK team_id) with location, level, mascot, and active season span.';
COMMENT ON TABLE athletic_data.team_seasons IS 'Per-season team records (PK team_id, sport, season_id) with roster and meet counts.';
COMMENT ON TABLE athletic_data.meets IS 'Master directory of unique meets (PK meet_id) with dates and venue locations.';
COMMENT ON TABLE athletic_data.team_meets IS 'Team meet schedules linking teams to meets per season (PK team_id, sport, season_id, meet_id).';
COMMENT ON VIEW athletic_data.athlete_prs IS 'Best mark (PR) per athlete per sport and event, ordered by sort_int ASC.';
COMMENT ON VIEW athletic_data.seasons IS 'Rollup of performance, athlete, team, event, and meet counts by competition_level, sport, and season_year.';
COMMENT ON VIEW athletic_data.event_catalog IS 'Catalog of all normalized event_short codes, categories, and row counts.';
COMMENT ON VIEW athletic_data.harvest_summary IS 'Live status comparing raw scraped pages in slate_athletic.browser_pages against synced relational tables in athletic_data.';
