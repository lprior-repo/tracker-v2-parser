CREATE OR REPLACE FUNCTION slate_athletic.keep_class_scope()
RETURNS trigger
LANGUAGE plpgsql
AS $function$
BEGIN
 IF NEW.status='pending' THEN
   IF NEW.state = 'NCAA_D3' THEN RETURN NEW; END IF;
   IF NOT slate_athletic.class_eligible(NEW.url) THEN RETURN NULL; END IF;
   IF split_part(NEW.url,'/',4)='team' THEN NEW.priority=greatest(NEW.priority,100); END IF;
 END IF;
 RETURN NEW;
END
$function$;

WITH outdoor_divs(season_year, div_id) AS (
    VALUES
        (2026, 168302), (2025, 157273), (2024, 143812), (2023, 134381),
        (2022, 125049), (2021, 115963), (2020, 106938), (2019, 97912),
        (2018, 89065),  (2017, 79816),  (2016, 70613),  (2015, 59589),
        (2014, 49473),  (2013, 43207),  (2012, 32402),  (2011, 28089),
        (2010, 17328),  (2009, 12629),  (2008, 9372)
),
indoor_divs(season_year, div_id) AS (
    VALUES
        (2026, 172918), (2025, 161897), (2024, 148658), (2023, 139207),
        (2022, 129827), (2021, 120688), (2020, 111602), (2019, 102455),
        (2018, 93589),  (2017, 84318),  (2016, 75097),  (2015, 63931),
        (2014, 53070),  (2013, 39919),  (2012, 35751),  (2011, 25053),
        (2010, 20576),  (2009, 15034),  (2008, 9512)
),
outdoor_events(gender, event_code) AS (
    VALUES
        ('m', '100m'), ('m', '200m'), ('m', '400m'), ('m', '800m'),
        ('m', '1500m'), ('m', '3000m'), ('m', '5000m'), ('m', '118'),
        ('m', '110mh'), ('m', '400mh'), ('m', '3ksteeple'),
        ('m', '4x100m'), ('m', '4x400m'),
        ('m', 'hj'), ('m', 'pv'), ('m', 'lj'), ('m', 'tj'),
        ('m', 'shot'), ('m', 'discus'), ('m', 'hammer'), ('m', 'javelin'),
        ('m', 'decathlon'),
        ('f', '100m'), ('f', '200m'), ('f', '400m'), ('f', '800m'),
        ('f', '1500m'), ('f', '3000m'), ('f', '5000m'), ('f', '118'),
        ('f', '100mh'), ('f', '400mh'), ('f', '3ksteeple'),
        ('f', '4x100m'), ('f', '4x400m'),
        ('f', 'hj'), ('f', 'pv'), ('f', 'lj'), ('f', 'tj'),
        ('f', 'shot'), ('f', 'discus'), ('f', 'hammer'), ('f', 'javelin'),
        ('f', 'heptathlon')
),
indoor_events(gender, event_code) AS (
    VALUES
        ('m', '60m'), ('m', '200m'), ('m', '400m'), ('m', '800m'),
        ('m', '1mile'), ('m', '3000m'), ('m', '5000m'), ('m', '60mh'),
        ('m', '4x400m'), ('m', '40'),
        ('m', 'hj'), ('m', 'pv'), ('m', 'lj'), ('m', 'tj'),
        ('m', 'shot'), ('m', 'weight'), ('m', 'heptathlon'),
        ('f', '60m'), ('f', '200m'), ('f', '400m'), ('f', '800m'),
        ('f', '1mile'), ('f', '3000m'), ('f', '5000m'), ('f', '60mh'),
        ('f', '4x400m'), ('f', '40'),
        ('f', 'hj'), ('f', 'pv'), ('f', 'lj'), ('f', 'tj'),
        ('f', 'shot'), ('f', 'weight'), ('f', '127')
),
college_grades(grade_id) AS (
    VALUES (21), (22), (23), (24)
),
all_urls AS (
    SELECT
        format(
            'https://www.athletic.net/TrackAndField/rankings/list/%s/%s/%s?grades=%s',
            d.div_id, e.gender, e.event_code, g.grade_id
        ) AS url
    FROM outdoor_divs d
    CROSS JOIN outdoor_events e
    CROSS JOIN college_grades g
    UNION ALL
    SELECT
        format(
            'https://www.athletic.net/TrackAndField/rankings/list/%s/%s/%s?grades=%s',
            d.div_id, e.gender, e.event_code, g.grade_id
        ) AS url
    FROM indoor_divs d
    CROSS JOIN indoor_events e
    CROSS JOIN college_grades g
)
INSERT INTO slate_athletic.browser_pages (url, state, priority, status)
SELECT url, 'NCAA_D3', 200, 'pending'
FROM all_urls
ON CONFLICT (url) DO NOTHING;
