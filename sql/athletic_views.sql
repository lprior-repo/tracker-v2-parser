CREATE SCHEMA IF NOT EXISTS athletic_data;

CREATE OR REPLACE VIEW athletic_data.performances AS
SELECT
    bp.url AS source_url,
    split_part(bp.url, '/', 4) AS discipline,
    split_part(bp.url, '/', 8) AS gender,
    CASE
        WHEN split_part(bp.url, '/', 7) ~ '^[0-9]+$' THEN split_part(bp.url, '/', 7)::bigint
    END AS division_id,
    CASE
        WHEN (r->>'SeasonID') ~ '^[0-9]+$' THEN (r->>'SeasonID')::integer
    END AS season_id,
    CASE
        WHEN (r->>'GradeID') ~ '^[0-9]+$' THEN (r->>'GradeID')::integer
    END AS grade_id,
    CASE
        WHEN (r->>'AthleteID') ~ '^[0-9]+$' THEN (r->>'AthleteID')::bigint
    END AS athlete_id,
    r->>'AthleteName' AS athlete_name,
    CASE
        WHEN (r->>'TeamID') ~ '^[0-9]+$' THEN (r->>'TeamID')::bigint
    END AS team_id,
    r->>'TeamName' AS team_name,
    r->>'State' AS state,
    r->>'Country' AS country,
    coalesce(r->>'Event', CASE WHEN (r->>'Distance') IS NOT NULL THEN (r->>'Distance') || 'm' END) AS event_name,
    coalesce(r->>'EventShort', split_part(split_part(bp.url, '/', 9), '?', 1)) AS event_short,
    CASE
        WHEN (r->>'Distance') ~ '^[0-9]+$' THEN (r->>'Distance')::integer
    END AS distance_m,
    coalesce(
        r->>'display',
        CASE
            WHEN (r->>'SortInt') ~ '^[0-9]+$' THEN
                ((r->>'SortInt')::bigint / 60000)::text
                || ':'
                || lpad((((r->>'SortInt')::bigint % 60000) / 1000)::text, 2, '0')
                || '.'
                || (((r->>'SortInt')::bigint % 1000) / 100)::text
        END
    ) AS mark_display,
    r->>'display_secondary' AS mark_secondary,
    CASE
        WHEN coalesce(r->>'SortIntCalc', r->>'SortInt') ~ '^-?[0-9]+$'
            THEN coalesce(r->>'SortIntCalc', r->>'SortInt')::bigint
    END AS sort_int,
    CASE
        WHEN (r->>'Wind') ~ '^-?[0-9]+(\.[0-9]+)?$' THEN (r->>'Wind')::numeric
    END AS wind,
    CASE
        WHEN (r->>'rank') ~ '^[0-9]+$' THEN (r->>'rank')::integer
    END AS rank,
    CASE
        WHEN (r->>'MeetID') ~ '^[0-9]+$' THEN (r->>'MeetID')::bigint
    END AS meet_id,
    r->>'MeetName' AS meet_name,
    CASE
        WHEN (r->>'ResultDate') ~ '^[0-9]{4}-[0-9]{2}-[0-9]{2}' THEN (r->>'ResultDate')::timestamp
    END AS result_date,
    CASE
        WHEN (r->>'IDResult') ~ '^[0-9]+$' THEN (r->>'IDResult')::bigint
    END AS result_id,
    r->>'shortCode' AS result_short_code,
    'api_lane'::text AS source_kind
FROM slate_athletic.browser_pages bp
CROSS JOIN LATERAL jsonb_array_elements(coalesce(bp.receipt->'rows', '[]'::jsonb)) AS r
WHERE bp.status = 'saved'
  AND bp.url LIKE '%/rankings/list/%'
  AND jsonb_typeof(r) = 'object'
  AND coalesce((r->>'blurred')::boolean, false) = false

UNION ALL

SELECT
    bp.url AS source_url,
    split_part(bp.url, '/', 4) AS discipline,
    split_part(bp.url, '/', 8) AS gender,
    CASE
        WHEN split_part(bp.url, '/', 7) ~ '^[0-9]+$' THEN split_part(bp.url, '/', 7)::bigint
    END AS division_id,
    NULL::integer AS season_id,
    CASE
        WHEN (r->>3) ~ '^[0-9]+$' THEN (r->>3)::integer
    END AS grade_id,
    CASE
        WHEN (r->>1) ~ '^[0-9]+$' THEN (r->>1)::bigint
    END AS athlete_id,
    r->>0 AS athlete_name,
    CASE
        WHEN (r->>2) ~ '^[0-9]+$' THEN (r->>2)::bigint
    END AS team_id,
    r->>4 AS team_name,
    bp.state AS state,
    NULL::text AS country,
    NULL::text AS event_name,
    split_part(split_part(bp.url, '/', 9), '?', 1) AS event_short,
    NULL::integer AS distance_m,
    m->>1 AS mark_display,
    NULL::text AS mark_secondary,
    NULL::bigint AS sort_int,
    NULL::numeric AS wind,
    idx::integer AS rank,
    NULL::bigint AS meet_id,
    NULL::text AS meet_name,
    NULL::timestamp AS result_date,
    NULL::bigint AS result_id,
    m->>2 AS result_short_code,
    'browser_legacy'::text AS source_kind
FROM slate_athletic.browser_pages bp
CROSS JOIN LATERAL jsonb_array_elements(coalesce(bp.receipt->'rows', '[]'::jsonb)) WITH ORDINALITY AS row_el(r, idx)
LEFT JOIN LATERAL (
    SELECT mk
    FROM jsonb_array_elements(coalesce(bp.receipt->'marks', '[]'::jsonb)) WITH ORDINALITY AS mark_el(mk, m_idx)
    WHERE m_idx = idx
    LIMIT 1
) mark_match ON true
CROSS JOIN LATERAL (SELECT mark_match.mk AS m) m_wrap
WHERE bp.status = 'saved'
  AND bp.url LIKE '%/rankings/list/%'
  AND jsonb_typeof(r) = 'array';

CREATE OR REPLACE VIEW athletic_data.teams AS
SELECT
    coalesce(
        CASE WHEN (bp.receipt->'team'->>'IDTeam') ~ '^[0-9]+$' THEN (bp.receipt->'team'->>'IDTeam')::bigint END,
        CASE WHEN (bp.receipt->>'teamId') ~ '^[0-9]+$' THEN (bp.receipt->>'teamId')::bigint END
    ) AS team_id,
    bp.receipt->'team'->>'Name' AS team_name,
    bp.receipt->'team'->>'TeamCode' AS team_code,
    bp.receipt->'team'->>'City' AS city,
    bp.receipt->'team'->>'State' AS state,
    bp.receipt->'team'->>'ZipCode' AS zip_code,
    bp.receipt->'team'->>'Country' AS country,
    bp.receipt->'team'->>'Address' AS address,
    bp.receipt->'team'->>'Phone' AS phone,
    bp.receipt->'team'->>'Website' AS website,
    CASE WHEN (bp.receipt->'team'->>'Level') ~ '^[0-9]+$' THEN (bp.receipt->'team'->>'Level')::integer END AS level,
    CASE WHEN (bp.receipt->'team'->>'RegionID') ~ '^[0-9]+$' THEN (bp.receipt->'team'->>'RegionID')::integer END AS region_id,
    bp.receipt->>'sport' AS sport,
    CASE WHEN (bp.receipt->>'year') ~ '^[0-9]+$' THEN (bp.receipt->>'year')::integer END AS year,
    CASE WHEN (bp.receipt->'seasonInfo'->>'seasonId') ~ '^[0-9]+$' THEN (bp.receipt->'seasonInfo'->>'seasonId')::integer END AS season_id,
    CASE WHEN (bp.receipt->>'athleteCount') ~ '^[0-9]+$' THEN (bp.receipt->>'athleteCount')::integer ELSE 0 END AS athlete_count,
    CASE WHEN (bp.receipt->>'calendarCount') ~ '^[0-9]+$' THEN (bp.receipt->>'calendarCount')::integer ELSE 0 END AS calendar_count,
    coalesce((bp.receipt->>'notFound')::boolean, false) AS not_found,
    bp.url AS source_url,
    bp.finished AS captured_at
FROM slate_athletic.browser_pages bp
WHERE bp.status = 'saved'
  AND bp.receipt->>'source' = 'athletic_api_team';

CREATE OR REPLACE VIEW athletic_data.team_rosters AS
SELECT
    coalesce(
        CASE WHEN (bp.receipt->'team'->>'IDTeam') ~ '^[0-9]+$' THEN (bp.receipt->'team'->>'IDTeam')::bigint END,
        CASE WHEN (bp.receipt->>'teamId') ~ '^[0-9]+$' THEN (bp.receipt->>'teamId')::bigint END
    ) AS team_id,
    bp.receipt->'team'->>'Name' AS team_name,
    bp.receipt->'team'->>'State' AS state,
    bp.receipt->>'sport' AS sport,
    CASE WHEN (bp.receipt->>'year') ~ '^[0-9]+$' THEN (bp.receipt->>'year')::integer END AS year,
    CASE WHEN (bp.receipt->'seasonInfo'->>'seasonId') ~ '^[0-9]+$' THEN (bp.receipt->'seasonInfo'->>'seasonId')::integer END AS season_id,
    CASE WHEN (a->>'ID') ~ '^[0-9]+$' THEN (a->>'ID')::bigint END AS athlete_id,
    a->>'Name' AS athlete_name,
    a->>'Gender' AS gender,
    bp.url AS source_url
FROM slate_athletic.browser_pages bp
CROSS JOIN LATERAL jsonb_array_elements(coalesce(bp.receipt->'athletes', '[]'::jsonb)) AS a
WHERE bp.status = 'saved'
  AND bp.receipt->>'source' = 'athletic_api_team'
  AND jsonb_typeof(a) = 'object';

CREATE OR REPLACE VIEW athletic_data.team_meets AS
SELECT
    coalesce(
        CASE WHEN (bp.receipt->'team'->>'IDTeam') ~ '^[0-9]+$' THEN (bp.receipt->'team'->>'IDTeam')::bigint END,
        CASE WHEN (bp.receipt->>'teamId') ~ '^[0-9]+$' THEN (bp.receipt->>'teamId')::bigint END
    ) AS team_id,
    bp.receipt->'team'->>'Name' AS team_name,
    bp.receipt->'team'->>'State' AS team_state,
    bp.receipt->>'sport' AS sport,
    CASE WHEN (bp.receipt->>'year') ~ '^[0-9]+$' THEN (bp.receipt->>'year')::integer END AS year,
    CASE WHEN (bp.receipt->'seasonInfo'->>'seasonId') ~ '^[0-9]+$' THEN (bp.receipt->'seasonInfo'->>'seasonId')::integer END AS season_id,
    CASE WHEN (c->>'MeetID') ~ '^[0-9]+$' THEN (c->>'MeetID')::bigint END AS meet_id,
    c->>'Name' AS meet_name,
    CASE WHEN (c->>'StartDate') ~ '^[0-9]{4}-[0-9]{2}-[0-9]{2}' THEN (c->>'StartDate')::timestamp END AS start_date,
    CASE WHEN (c->>'EndDate') ~ '^[0-9]{4}-[0-9]{2}-[0-9]{2}' THEN (c->>'EndDate')::timestamp END AS end_date,
    c->>'Gender' AS gender,
    coalesce((c->>'MeetHasResults') = '1', false) AS has_results,
    c->'Location'->>'Name' AS location_name,
    c->'Location'->>'City' AS location_city,
    c->'Location'->>'State' AS location_state,
    bp.url AS source_url
FROM slate_athletic.browser_pages bp
CROSS JOIN LATERAL jsonb_array_elements(coalesce(bp.receipt->'calendar', '[]'::jsonb)) AS c
WHERE bp.status = 'saved'
  AND bp.receipt->>'source' = 'athletic_api_team'
  AND jsonb_typeof(c) = 'object';

CREATE OR REPLACE VIEW athletic_data.athletes AS
SELECT DISTINCT ON (athlete_id)
    athlete_id,
    athlete_name,
    gender,
    team_id,
    team_name,
    state,
    season_id,
    grade_id
FROM (
    SELECT
        athlete_id,
        athlete_name,
        gender,
        team_id,
        team_name,
        state,
        season_id,
        grade_id,
        1 AS priority
    FROM athletic_data.performances
    WHERE athlete_id IS NOT NULL
    UNION ALL
    SELECT
        athlete_id,
        athlete_name,
        lower(gender) AS gender,
        team_id,
        team_name,
        state,
        season_id,
        NULL::integer AS grade_id,
        2 AS priority
    FROM athletic_data.team_rosters
    WHERE athlete_id IS NOT NULL
) combined
ORDER BY athlete_id, priority, season_id DESC NULLS LAST, grade_id DESC NULLS LAST;

CREATE OR REPLACE VIEW athletic_data.harvest_summary AS
SELECT
    count(*) FILTER (WHERE status = 'saved') AS saved_pages,
    count(*) FILTER (WHERE status = 'saved' AND url LIKE '%/rankings/list/%') AS saved_rankings,
    count(*) FILTER (WHERE status = 'saved' AND url LIKE '%/team/%') AS saved_teams,
    count(*) FILTER (WHERE status = 'pending' AND url LIKE '%/rankings/list/%') AS pending_rankings,
    count(*) FILTER (WHERE status = 'pending' AND url LIKE '%/team/%') AS pending_teams,
    max(finished) AS last_saved_at
FROM slate_athletic.browser_pages;
