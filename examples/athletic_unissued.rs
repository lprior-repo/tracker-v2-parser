use anyhow::{Result, ensure};
use sqlx::{Connection, PgConnection, postgres::PgConnectOptions};
use std::str::FromStr;

const RESTORE: &str = r"WITH expected(url,detail) AS (VALUES
('https://www.athletic.net/TrackAndField/rankings/list/168416/m/800m?grades=10&page=59','Chrome communication failed'),
('https://www.athletic.net/TrackAndField/rankings/list/168416/f/100m?grades=10&page=164','Concurrent dispatch stopped'),
('https://www.athletic.net/CrossCountry/rankings/list/80089/f/5000?grades=11&page=8','Concurrent dispatch stopped'),
('https://www.athletic.net/CrossCountry/rankings/list/80089/f/5000?grades=10&page=9','Concurrent dispatch stopped')
), previous AS (
 SELECT p.* FROM slate_athletic.browser_pages p JOIN expected e USING(url)
 WHERE p.status='blocked' AND p.reason=e.detail AND p.requests=0 AND p.receipt IS NULL
 AND p.attempts=1 AND p.priority=4 AND p.started >= timestamptz '2026-12-18 16:50:18+00'
 AND p.finished < timestamptz '2026-12-18 16:50:19+00'
 AND EXISTS (SELECT FROM slate_athletic.browser_pages s WHERE s.status='saved'
 AND split_part(s.url,'&page=',1)=split_part(p.url,'&page=',1)
 AND s.receipt->>'next_page'=split_part(p.url,'&page=',2)) FOR UPDATE OF p
), archived AS (
 INSERT INTO slate_athletic.unissued_pages(url,prior_attempt) SELECT url,to_jsonb(previous) FROM previous
 WHERE (SELECT count(*) FROM previous)=4 ON CONFLICT DO NOTHING RETURNING url
)
UPDATE slate_athletic.browser_pages SET status='pending',started=NULL,finished=NULL,attempts=0,reason=NULL
WHERE url IN (SELECT url FROM archived)";
const CANCELLATION: &str = r"WITH expected(url,amount,detail) AS (VALUES
('https://www.athletic.net/CrossCountry/rankings/list/80089/f/5000?grades=11&page=103',2,'Resource failed: XHR net::ERR_ABORTED'),
('https://www.athletic.net/CrossCountry/rankings/list/80089/m/5000?grades=9&page=24',2,'Concurrent dispatch stopped'),
('https://www.athletic.net/CrossCountry/rankings/list/80089/m/5000?grades=10&page=25',2,'Concurrent dispatch stopped'),
('https://www.athletic.net/CrossCountry/rankings/list/80089/f/5000?grades=9&page=24',0,'Concurrent dispatch stopped'),
('https://www.athletic.net/CrossCountry/rankings/list/80089/f/5000?grades=10&page=104',0,'Concurrent dispatch stopped'),
('https://www.athletic.net/CrossCountry/rankings/list/80089/m/5000?grades=11&page=24',1,'Concurrent dispatch stopped'),
('https://www.athletic.net/TrackAndField/rankings/list/168416/m/800m?grades=10&page=105',2,'Concurrent dispatch stopped'),
('https://www.athletic.net/TrackAndField/rankings/list/168416/f/100m?grades=10&page=208',0,'Concurrent dispatch stopped')
), previous AS (
 SELECT p.* FROM slate_athletic.browser_pages p JOIN expected e USING(url)
 WHERE p.status='blocked' AND p.reason=e.detail AND p.requests=e.amount AND p.receipt IS NULL
 AND p.attempts=1 AND p.priority=4 AND p.started >= timestamptz '2026-12-18 17:08:12+00'
 AND p.finished BETWEEN timestamptz '2026-12-18 17:08:54+00' AND timestamptz '2026-12-18 17:08:56+00'
 AND EXISTS (SELECT FROM slate_athletic.browser_pages s WHERE s.status='saved'
 AND split_part(s.url,'&page=',1)=split_part(p.url,'&page=',1)
 AND s.receipt->>'next_page'=split_part(p.url,'&page=',2)) FOR UPDATE OF p
), archived AS (
 INSERT INTO slate_athletic.canceled_group(url,prior_attempt) SELECT url,to_jsonb(previous) FROM previous
 WHERE (SELECT count(*) FROM previous)=8 ON CONFLICT DO NOTHING RETURNING url
)
UPDATE slate_athletic.browser_pages SET status='pending',started=NULL,finished=NULL,attempts=0,reason=NULL
WHERE url IN (SELECT url FROM archived)";
const BETWEEN_BATCHES: &str = r"WITH expected(url,amount,detail) AS (VALUES
('https://www.athletic.net/CrossCountry/rankings/list/80089/m/5000?grades=9&page=67',1,'Resource failed: XHR net::ERR_ABORTED'),
('https://www.athletic.net/CrossCountry/rankings/list/80089/f/5000?grades=11&page=285',0,'Concurrent dispatch stopped'),
('https://www.athletic.net/TrackAndField/rankings/list/168416/f/100m?grades=10&page=229',0,'Concurrent dispatch stopped'),
('https://www.athletic.net/CrossCountry/rankings/list/80089/m/5000?grades=11&page=64',0,'Concurrent dispatch stopped'),
('https://www.athletic.net/TrackAndField/rankings/list/168416/m/800m?grades=10&page=125',0,'Concurrent dispatch stopped'),
('https://www.athletic.net/CrossCountry/rankings/list/80089/f/5000?grades=10&page=295',0,'Concurrent dispatch stopped'),
('https://www.athletic.net/CrossCountry/rankings/list/80089/m/5000?grades=10&page=180',0,'Concurrent dispatch stopped'),
('https://www.athletic.net/CrossCountry/rankings/list/80089/f/5000?grades=9&page=222',0,'Concurrent dispatch stopped')
), previous AS (
 SELECT p.* FROM slate_athletic.browser_pages p JOIN expected e USING(url)
 WHERE p.status='blocked' AND p.reason=e.detail AND p.requests=e.amount AND p.receipt IS NULL
 AND p.attempts=1 AND p.priority=4 AND p.started >= timestamptz '2026-12-18 17:37:37+00'
 AND p.finished BETWEEN timestamptz '2026-12-18 17:37:37+00' AND timestamptz '2026-12-18 17:37:38+00'
 AND EXISTS (SELECT FROM slate_athletic.browser_pages s WHERE s.status='saved'
 AND split_part(s.url,'&page=',1)=split_part(p.url,'&page=',1)
 AND s.receipt->>'next_page'=split_part(p.url,'&page=',2)) FOR UPDATE OF p
), archived AS (
 INSERT INTO slate_athletic.canceled_group(url,prior_attempt) SELECT url,to_jsonb(previous) FROM previous
 WHERE (SELECT count(*) FROM previous)=8 ON CONFLICT DO NOTHING RETURNING url
)
UPDATE slate_athletic.browser_pages SET status='pending',started=NULL,finished=NULL,attempts=0,reason=NULL
WHERE url IN (SELECT url FROM archived)";
const PAGINATION: &str = r"WITH expected(url,amount,detail) AS (VALUES
('https://www.athletic.net/CrossCountry/rankings/list/80089/f/5000?grades=9&page=233',2,'Resource failed: XHR net::ERR_ABORTED'),
('https://www.athletic.net/CrossCountry/rankings/list/80089/m/5000?grades=10&page=190',1,'Concurrent dispatch stopped'),
('https://www.athletic.net/CrossCountry/rankings/list/80089/f/5000?grades=11&page=296',2,'Concurrent dispatch stopped'),
('https://www.athletic.net/CrossCountry/rankings/list/80089/f/5000?grades=10&page=306',2,'Concurrent dispatch stopped'),
('https://www.athletic.net/TrackAndField/rankings/list/168416/f/100m?grades=10&page=233',0,'Concurrent dispatch stopped'),
('https://www.athletic.net/CrossCountry/rankings/list/80089/m/5000?grades=11&page=74',1,'Concurrent dispatch stopped'),
('https://www.athletic.net/CrossCountry/rankings/list/80089/m/5000?grades=9&page=78',1,'Concurrent dispatch stopped'),
('https://www.athletic.net/TrackAndField/rankings/list/168416/m/800m?grades=10&page=129',1,'Concurrent dispatch stopped')
), previous AS (
 SELECT p.* FROM slate_athletic.browser_pages p JOIN expected e USING(url)
 WHERE p.status='blocked' AND p.reason=e.detail AND p.requests=e.amount AND p.receipt IS NULL
 AND p.attempts=1 AND p.priority=4 AND p.started >= timestamptz '2026-12-18 17:47:15+00'
 AND p.finished BETWEEN timestamptz '2026-12-18 17:47:51+00' AND timestamptz '2026-12-18 17:47:53+00'
 AND EXISTS (SELECT FROM slate_athletic.browser_pages s WHERE s.status='saved'
 AND split_part(s.url,'&page=',1)=split_part(p.url,'&page=',1)
 AND s.receipt->>'next_page'=split_part(p.url,'&page=',2)) FOR UPDATE OF p
), archived AS (
 INSERT INTO slate_athletic.canceled_group(url,prior_attempt) SELECT url,to_jsonb(previous) FROM previous
 WHERE (SELECT count(*) FROM previous)=8 ON CONFLICT DO NOTHING RETURNING url
)
UPDATE slate_athletic.browser_pages SET status='pending',started=NULL,finished=NULL,attempts=0,reason=NULL
WHERE url IN (SELECT url FROM archived)";
const XC252: &str = r"WITH expected(url,amount,detail) AS (VALUES
('https://www.athletic.net/CrossCountry/rankings/list/80089/m/5000?grades=10&page=252',2,'Resource failed: XHR net::ERR_ABORTED'),
('https://www.athletic.net/CrossCountry/rankings/list/85948/m/5000?grades=10&page=20',1,'Concurrent dispatch stopped'),
('https://www.athletic.net/CrossCountry/rankings/list/80089/f/5000?grades=9&page=310',1,'Concurrent dispatch stopped'),
('https://www.athletic.net/TrackAndField/rankings/list/157372/f/1600m?grades=9&page=12',4,'Concurrent dispatch stopped'),
('https://www.athletic.net/CrossCountry/rankings/list/85948/m/5000?grades=12&page=19',1,'Concurrent dispatch stopped'),
('https://www.athletic.net/CrossCountry/rankings/list/80089/m/5000?grades=9&page=146',3,'Concurrent dispatch stopped'),
('https://www.athletic.net/TrackAndField/rankings/list/168416/m/800m?grades=10&page=174',3,'Concurrent dispatch stopped'),
('https://www.athletic.net/TrackAndField/rankings/list/157372/f/100m?grades=10&page=10',1,'Concurrent dispatch stopped'),
('https://www.athletic.net/CrossCountry/rankings/list/85948/f/5000?grades=10&page=17',1,'Concurrent dispatch stopped'),
('https://www.athletic.net/TrackAndField/rankings/list/168416/f/100m?grades=10&page=274',3,'Concurrent dispatch stopped'),
('https://www.athletic.net/TrackAndField/rankings/list/157372/f/100m?grades=9&page=10',3,'Concurrent dispatch stopped'),
('https://www.athletic.net/TrackAndField/rankings/list/157372/f/1mile?grades=9',28,'Concurrent dispatch stopped'),
('https://www.athletic.net/TrackAndField/rankings/list/157372/f/1600m?grades=10&page=10',2,'Concurrent dispatch stopped'),
('https://www.athletic.net/TrackAndField/rankings/list/157372/f/1500m?grades=9&page=13',1,'Concurrent dispatch stopped'),
('https://www.athletic.net/CrossCountry/rankings/list/85948/m/5000?grades=9&page=19',2,'Concurrent dispatch stopped'),
('https://www.athletic.net/TrackAndField/rankings/list/157372/f/1500m?grades=10&page=12',3,'Concurrent dispatch stopped'),
('https://www.athletic.net/CrossCountry/rankings/list/85948/f/5000?grades=9&page=20',0,'Concurrent dispatch stopped')
), previous AS (
 SELECT p.* FROM slate_athletic.browser_pages p JOIN expected e USING(url)
 WHERE p.status='blocked' AND p.reason=e.detail AND p.requests=e.amount AND p.receipt IS NULL
 AND p.attempts=1 AND p.state='' AND (p.priority=4 OR (p.priority BETWEEN 5 AND 7 AND p.url='https://www.athletic.net/TrackAndField/rankings/list/157372/f/1mile?grades=9')) AND p.started >= timestamptz '2026-12-18 17:59:04+00'
 AND p.finished BETWEEN timestamptz '2026-12-18 17:59:27+00' AND timestamptz '2026-12-18 17:59:29+00'
 AND (p.url='https://www.athletic.net/TrackAndField/rankings/list/157372/f/1mile?grades=9' OR EXISTS (SELECT FROM slate_athletic.browser_pages s WHERE s.status='saved'
 AND split_part(s.url,'&page=',1)=split_part(p.url,'&page=',1)
 AND s.receipt->>'next_page'=split_part(p.url,'&page=',2))) FOR UPDATE OF p
), archived AS (
 INSERT INTO slate_athletic.canceled_group(url,prior_attempt) SELECT url,to_jsonb(previous) FROM previous
 WHERE (SELECT count(*) FROM previous)=17 ON CONFLICT DO NOTHING RETURNING url
)
UPDATE slate_athletic.browser_pages SET status='pending',started=NULL,finished=NULL,attempts=0,reason=NULL
WHERE url IN (SELECT url FROM archived)";
const XC247: &str = r"WITH expected(url,amount,detail) AS (VALUES
('https://www.athletic.net/CrossCountry/rankings/list/80089/m/5000?grades=11&page=247',2,'Resource failed: XHR net::ERR_ABORTED'),
('https://www.athletic.net/CrossCountry/rankings/list/80089/m/5000?grades=9&page=275',2,'Concurrent dispatch stopped'),
('https://www.athletic.net/CrossCountry/rankings/list/85948/f/5000?grades=12&page=162',0,'Concurrent dispatch stopped'),
('https://www.athletic.net/CrossCountry/rankings/list/85948/f/5000?grades=10&page=169',2,'Concurrent dispatch stopped'),
('https://www.athletic.net/CrossCountry/rankings/list/80089/m/5000?grades=10&page=374',2,'Concurrent dispatch stopped'),
('https://www.athletic.net/TrackAndField/rankings/list/157372/f/100m?grades=9&page=38',0,'Concurrent dispatch stopped'),
('https://www.athletic.net/CrossCountry/rankings/list/85948/f/5000?grades=9&page=173',1,'Concurrent dispatch stopped'),
('https://www.athletic.net/TrackAndField/rankings/list/157372/m/100m?grades=10&page=8',3,'Concurrent dispatch stopped'),
('https://www.athletic.net/CrossCountry/rankings/list/85948/m/5000?grades=9&page=62',2,'Concurrent dispatch stopped'),
('https://www.athletic.net/TrackAndField/rankings/list/157372/f/1600m?grades=10&page=46',0,'Concurrent dispatch stopped'),
('https://www.athletic.net/TrackAndField/rankings/list/157372/f/100m?grades=10&page=38',1,'Concurrent dispatch stopped'),
('https://www.athletic.net/CrossCountry/rankings/list/85948/m/5000?grades=10&page=140',0,'Concurrent dispatch stopped'),
('https://www.athletic.net/TrackAndField/rankings/list/157372/f/lj?grades=10&page=17',2,'Concurrent dispatch stopped'),
('https://www.athletic.net/CrossCountry/rankings/list/85948/m/5000?grades=12&page=103',1,'Concurrent dispatch stopped'),
('https://www.athletic.net/TrackAndField/rankings/list/157372/f/1600m?grades=9&page=49',3,'Concurrent dispatch stopped'),
('https://www.athletic.net/TrackAndField/rankings/list/157372/f/800m?grades=10&page=33',3,'Concurrent dispatch stopped'),
('https://www.athletic.net/TrackAndField/rankings/list/168416/m/800m?grades=10&page=202',0,'Concurrent dispatch stopped'),
('https://www.athletic.net/TrackAndField/rankings/list/168416/f/100m?grades=10&page=299',1,'Concurrent dispatch stopped'),
('https://www.athletic.net/TrackAndField/rankings/list/157372/f/lj?grades=9&page=16',4,'Concurrent dispatch stopped'),
('https://www.athletic.net/TrackAndField/rankings/list/157372/f/800m?grades=9&page=22',0,'Concurrent dispatch stopped')
), previous AS (
 SELECT p.* FROM slate_athletic.browser_pages p JOIN expected e USING(url)
 WHERE p.status='blocked' AND p.reason=e.detail AND p.requests=e.amount AND p.receipt IS NULL
 AND p.attempts=1 AND p.priority=4 AND p.state='' AND slate_athletic.class_eligible(p.url) AND p.started >= timestamptz '2026-12-18 18:19:15+00'
 AND p.finished BETWEEN timestamptz '2026-12-18 18:20:22+00' AND timestamptz '2026-12-18 18:20:24+00'
 AND EXISTS (SELECT FROM slate_athletic.browser_pages s WHERE s.status='saved'
 AND split_part(s.url,'&page=',1)=split_part(p.url,'&page=',1)
 AND s.receipt->>'next_page'=split_part(p.url,'&page=',2)) FOR UPDATE OF p
), archived AS (
 INSERT INTO slate_athletic.canceled_group(url,prior_attempt) SELECT url,to_jsonb(previous) FROM previous
 WHERE (SELECT count(*) FROM previous)=20 ON CONFLICT DO NOTHING RETURNING url
)
UPDATE slate_athletic.browser_pages SET status='pending',started=NULL,finished=NULL,attempts=0,reason=NULL
WHERE url IN (SELECT url FROM archived)";
const XC191: &str = r"WITH expected(url,amount,detail) AS (VALUES
('https://www.athletic.net/CrossCountry/rankings/list/85948/f/5000?grades=12&page=191',2,'Resource failed: XHR net::ERR_ABORTED'),
('https://www.athletic.net/CrossCountry/rankings/list/80089/m/5000?grades=9&page=301',2,'Concurrent dispatch stopped'),
('https://www.athletic.net/CrossCountry/rankings/list/80089/m/5000?grades=11&page=270',1,'Concurrent dispatch stopped'),
('https://www.athletic.net/CrossCountry/rankings/list/80089/m/5000?grades=10&page=397',1,'Concurrent dispatch stopped'),
('https://www.athletic.net/CrossCountry/rankings/list/85948/m/5000?grades=12&page=126',1,'Concurrent dispatch stopped'),
('https://www.athletic.net/CrossCountry/rankings/list/85948/f/5000?grades=9&page=204',2,'Concurrent dispatch stopped'),
('https://www.athletic.net/CrossCountry/rankings/list/85948/f/5000?grades=10&page=195',3,'Concurrent dispatch stopped'),
('https://www.athletic.net/CrossCountry/rankings/list/85948/m/5000?grades=10&page=162',3,'Concurrent dispatch stopped')
), previous AS (
 SELECT p.* FROM slate_athletic.browser_pages p JOIN expected e USING(url)
 WHERE p.status='blocked' AND p.reason=e.detail AND p.requests=e.amount AND p.receipt IS NULL
 AND p.attempts=1 AND p.priority=4 AND p.state='' AND slate_athletic.class_eligible(p.url) AND p.started >= timestamptz '2026-12-18 18:25:22+00'
 AND p.finished BETWEEN timestamptz '2026-12-18 18:25:29+00' AND timestamptz '2026-12-18 18:25:31+00'
 AND EXISTS (SELECT FROM slate_athletic.browser_pages s WHERE s.status='saved'
 AND split_part(s.url,'&page=',1)=split_part(p.url,'&page=',1)
 AND s.receipt->>'next_page'=split_part(p.url,'&page=',2)) FOR UPDATE OF p
), archived AS (
 INSERT INTO slate_athletic.canceled_group(url,prior_attempt) SELECT url,to_jsonb(previous) FROM previous
 WHERE (SELECT count(*) FROM previous)=8 ON CONFLICT DO NOTHING RETURNING url
)
UPDATE slate_athletic.browser_pages SET status='pending',started=NULL,finished=NULL,attempts=0,reason=NULL
WHERE url IN (SELECT url FROM archived)";
const XC212: &str = r"WITH expected(url,amount,detail) AS (VALUES
('https://www.athletic.net/CrossCountry/rankings/list/85948/f/5000?grades=12&page=212',2,'Resource failed: XHR net::ERR_ABORTED'),
('https://www.athletic.net/TrackAndField/rankings/list/168416/m/800m?grades=10&page=216',1,'Concurrent dispatch stopped'),
('https://www.athletic.net/CrossCountry/rankings/list/85948/m/5000?grades=10&page=180',1,'Concurrent dispatch stopped'),
('https://www.athletic.net/TrackAndField/rankings/list/157372/f/lj?grades=10&page=30',1,'Concurrent dispatch stopped'),
('https://www.athletic.net/CrossCountry/rankings/list/80089/m/5000?grades=11&page=289',1,'Concurrent dispatch stopped'),
('https://www.athletic.net/CrossCountry/rankings/list/85948/m/5000?grades=12&page=145',1,'Concurrent dispatch stopped'),
('https://www.athletic.net/TrackAndField/rankings/list/157372/f/800m?grades=9&page=37',1,'Concurrent dispatch stopped'),
('https://www.athletic.net/CrossCountry/rankings/list/80089/m/5000?grades=10&page=417',2,'Concurrent dispatch stopped'),
('https://www.athletic.net/CrossCountry/rankings/list/85948/f/5000?grades=10&page=218',2,'Concurrent dispatch stopped'),
('https://www.athletic.net/TrackAndField/rankings/list/157372/f/800m?grades=10&page=48',1,'Concurrent dispatch stopped'),
('https://www.athletic.net/TrackAndField/rankings/list/157372/f/1600m?grades=9&page=67',3,'Concurrent dispatch stopped'),
('https://www.athletic.net/TrackAndField/rankings/list/157372/f/lj?grades=9&page=30',2,'Concurrent dispatch stopped'),
('https://www.athletic.net/TrackAndField/rankings/list/157372/f/100m?grades=10&page=50',1,'Concurrent dispatch stopped'),
('https://www.athletic.net/CrossCountry/rankings/list/85948/m/5000?grades=9&page=83',1,'Concurrent dispatch stopped'),
('https://www.athletic.net/CrossCountry/rankings/list/80089/m/5000?grades=9&page=324',2,'Concurrent dispatch stopped'),
('https://www.athletic.net/TrackAndField/rankings/list/157372/m/100m?grades=10&page=23',1,'Concurrent dispatch stopped'),
('https://www.athletic.net/TrackAndField/rankings/list/157372/f/1600m?grades=10&page=65',1,'Concurrent dispatch stopped'),
('https://www.athletic.net/TrackAndField/rankings/list/157372/f/100m?grades=9&page=51',2,'Concurrent dispatch stopped'),
('https://www.athletic.net/CrossCountry/rankings/list/85948/f/5000?grades=9&page=228',0,'Concurrent dispatch stopped'),
('https://www.athletic.net/TrackAndField/rankings/list/168416/f/100m?grades=10&page=310',1,'Concurrent dispatch stopped')
), previous AS (
 SELECT p.* FROM slate_athletic.browser_pages p JOIN expected e USING(url)
 WHERE p.status='blocked' AND p.reason=e.detail AND p.requests=e.amount AND p.receipt IS NULL
 AND p.attempts=1 AND p.priority=4 AND p.state='' AND slate_athletic.class_eligible(p.url) AND p.started >= timestamptz '2026-12-18 18:56:13+00'
 AND p.finished BETWEEN timestamptz '2026-12-18 18:57:08+00' AND timestamptz '2026-12-18 18:57:10+00'
 AND EXISTS (SELECT FROM slate_athletic.browser_pages s WHERE s.status='saved'
 AND split_part(s.url,'&page=',1)=split_part(p.url,'&page=',1)
 AND s.receipt->>'next_page'=split_part(p.url,'&page=',2)) FOR UPDATE OF p
), archived AS (
 INSERT INTO slate_athletic.canceled_group(url,prior_attempt) SELECT url,to_jsonb(previous) FROM previous
 WHERE (SELECT count(*) FROM previous)=20 ON CONFLICT DO NOTHING RETURNING url
)
UPDATE slate_athletic.browser_pages SET status='pending',started=NULL,finished=NULL,attempts=0,reason=NULL
WHERE url IN (SELECT url FROM archived)";
const XC249: &str = r"WITH expected(url,amount,detail) AS (VALUES
('https://www.athletic.net/CrossCountry/rankings/list/85948/f/5000?grades=9&page=249',1,'Resource failed: XHR net::ERR_ABORTED'),
('https://www.athletic.net/CrossCountry/rankings/list/85948/f/5000?grades=12&page=255',15,'Concurrent dispatch stopped'),
('https://www.athletic.net/CrossCountry/rankings/list/85948/m/5000?grades=12&page=158',15,'Concurrent dispatch stopped'),
('https://www.athletic.net/TrackAndField/rankings/list/168416/m/800m?grades=10&page=228',15,'Concurrent dispatch stopped'),
('https://www.athletic.net/CrossCountry/rankings/list/85948/f/5000?grades=10&page=241',1,'Concurrent dispatch stopped'),
('https://www.athletic.net/TrackAndField/rankings/list/157372/f/800m?grades=10&page=58',2,'Concurrent dispatch stopped'),
('https://www.athletic.net/TrackAndField/rankings/list/157372/m/100m?grades=10&page=33',2,'Concurrent dispatch stopped'),
('https://www.athletic.net/TrackAndField/rankings/list/157372/f/1600m?grades=9&page=95',2,'Concurrent dispatch stopped'),
('https://www.athletic.net/TrackAndField/rankings/list/168416/f/100m?grades=10&page=322',2,'Concurrent dispatch stopped'),
('https://www.athletic.net/CrossCountry/rankings/list/80089/m/5000?grades=11&page=326',1,'Concurrent dispatch stopped'),
('https://www.athletic.net/CrossCountry/rankings/list/85948/m/5000?grades=10&page=194',14,'Concurrent dispatch stopped'),
('https://www.athletic.net/CrossCountry/rankings/list/85948/m/5000?grades=9&page=99',14,'Concurrent dispatch stopped'),
('https://www.athletic.net/TrackAndField/rankings/list/157372/f/800m?grades=9&page=52',2,'Concurrent dispatch stopped')
), previous AS (
 SELECT p.* FROM slate_athletic.browser_pages p JOIN expected e USING(url)
 WHERE p.status='blocked' AND p.reason=e.detail AND p.requests=e.amount AND p.receipt IS NULL
 AND p.attempts=1 AND p.priority=4 AND p.state='' AND slate_athletic.class_eligible(p.url) AND p.started >= timestamptz '2026-12-18 19:13:11+00'
 AND p.finished BETWEEN timestamptz '2026-12-18 19:13:38+00' AND timestamptz '2026-12-18 19:13:44+00'
 AND EXISTS (SELECT FROM slate_athletic.browser_pages s WHERE s.status='saved'
 AND split_part(s.url,'&page=',1)=split_part(p.url,'&page=',1)
 AND s.receipt->>'next_page'=split_part(p.url,'&page=',2)) FOR UPDATE OF p
), archived AS (
 INSERT INTO slate_athletic.canceled_group(url,prior_attempt) SELECT url,to_jsonb(previous) FROM previous
 WHERE (SELECT count(*) FROM previous)=13 ON CONFLICT DO NOTHING RETURNING url
)
UPDATE slate_athletic.browser_pages SET status='pending',started=NULL,finished=NULL,attempts=0,reason=NULL
WHERE url IN (SELECT url FROM archived)";
const TRACK344: &str = r"WITH expected(url,amount,detail) AS (VALUES
('https://www.athletic.net/CrossCountry/rankings/list/80089/m/5000?grades=11&page=362',0,'Concurrent dispatch stopped'),
('https://www.athletic.net/TrackAndField/rankings/list/168416/f/100m?grades=10&page=344',18,'Resource failed: XHR net::ERR_ABORTED'),
('https://www.athletic.net/CrossCountry/rankings/list/80089/m/5000?grades=10&page=493',0,'Concurrent dispatch stopped'),
('https://www.athletic.net/CrossCountry/rankings/list/85948/f/5000?grades=10&page=287',0,'Concurrent dispatch stopped'),
('https://www.athletic.net/TrackAndField/rankings/list/157372/f/800m?grades=10&page=84',16,'Concurrent dispatch stopped'),
('https://www.athletic.net/TrackAndField/rankings/list/157372/f/lj?grades=10&page=84',2,'Concurrent dispatch stopped'),
('https://www.athletic.net/CrossCountry/rankings/list/85948/f/5000?grades=9&page=296',1,'Concurrent dispatch stopped'),
('https://www.athletic.net/TrackAndField/rankings/list/157372/f/100m?grades=10&page=90',2,'Concurrent dispatch stopped'),
('https://www.athletic.net/CrossCountry/rankings/list/85948/f/5000?grades=12&page=299',1,'Concurrent dispatch stopped'),
('https://www.athletic.net/TrackAndField/rankings/list/157372/f/100m?grades=9&page=89',1,'Concurrent dispatch stopped'),
('https://www.athletic.net/TrackAndField/rankings/list/157372/f/lj?grades=9&page=73',4,'Concurrent dispatch stopped'),
('https://www.athletic.net/TrackAndField/rankings/list/157372/m/100m?grades=10&page=55',4,'Concurrent dispatch stopped'),
('https://www.athletic.net/TrackAndField/rankings/list/168416/m/800m?grades=10&page=251',1,'Concurrent dispatch stopped'),
('https://www.athletic.net/CrossCountry/rankings/list/85948/m/5000?grades=9&page=130',12,'Concurrent dispatch stopped'),
('https://www.athletic.net/TrackAndField/rankings/list/157372/f/800m?grades=9&page=80',3,'Concurrent dispatch stopped'),
('https://www.athletic.net/TrackAndField/rankings/list/157372/f/1600m?grades=10&page=127',29,'Concurrent dispatch stopped'),
('https://www.athletic.net/TrackAndField/rankings/list/157372/f/1600m?grades=9&page=125',21,'Concurrent dispatch stopped')
), previous AS (
 SELECT p.* FROM slate_athletic.browser_pages p JOIN expected e USING(url)
 WHERE p.status='blocked' AND p.reason=e.detail AND p.requests=e.amount AND p.receipt IS NULL
 AND p.attempts=1 AND p.priority=4 AND p.state='' AND slate_athletic.class_eligible(p.url) AND p.started >= timestamptz '2026-12-18 20:51:07+00'
 AND p.finished BETWEEN timestamptz '2026-12-18 20:51:38+00' AND timestamptz '2026-12-18 20:51:42+00'
 AND EXISTS (SELECT FROM slate_athletic.browser_pages s WHERE s.status='saved'
 AND split_part(s.url,'&page=',1)=split_part(p.url,'&page=',1)
 AND s.receipt->>'next_page'=split_part(p.url,'&page=',2)) FOR UPDATE OF p
), archived AS (
 INSERT INTO slate_athletic.canceled_group(url,prior_attempt) SELECT url,to_jsonb(previous) FROM previous
 WHERE (SELECT count(*) FROM previous)=17 ON CONFLICT DO NOTHING RETURNING url
)
UPDATE slate_athletic.browser_pages SET status='pending',started=NULL,finished=NULL,attempts=0,reason=NULL
WHERE url IN (SELECT url FROM archived)";
const TRACK356: &str = r"WITH expected(url,amount,detail) AS (VALUES
('https://www.athletic.net/TrackAndField/rankings/list/168416/f/100m?grades=10&page=356',17,'Resource failed: XHR net::ERR_ABORTED'),
('https://www.athletic.net/CrossCountry/rankings/list/85948/m/5000?grades=9&page=151',1,'Concurrent dispatch stopped'),
('https://www.athletic.net/TrackAndField/rankings/list/157372/m/100m?grades=9&page=21',3,'Concurrent dispatch stopped'),
('https://www.athletic.net/TrackAndField/rankings/list/157372/f/lj?grades=10&page=95',17,'Concurrent dispatch stopped'),
('https://www.athletic.net/TrackAndField/rankings/list/157372/f/800m?grades=10&page=98',1,'Concurrent dispatch stopped'),
('https://www.athletic.net/TrackAndField/rankings/list/157372/f/800m?grades=9&page=93',3,'Concurrent dispatch stopped'),
('https://www.athletic.net/TrackAndField/rankings/list/168416/m/800m?grades=10&page=263',3,'Concurrent dispatch stopped'),
('https://www.athletic.net/TrackAndField/rankings/list/157372/m/1500m?grades=10',29,'Concurrent dispatch stopped'),
('https://www.athletic.net/CrossCountry/rankings/list/80089/m/5000?grades=11&page=404',2,'Concurrent dispatch stopped'),
('https://www.athletic.net/TrackAndField/rankings/list/157372/f/100m?grades=9&page=113',2,'Concurrent dispatch stopped'),
('https://www.athletic.net/TrackAndField/rankings/list/157372/f/1600m?grades=9&page=158',5,'Concurrent dispatch stopped'),
('https://www.athletic.net/TrackAndField/rankings/list/157372/f/1600m?grades=10&page=144',1,'Concurrent dispatch stopped'),
('https://www.athletic.net/TrackAndField/rankings/list/157372/f/lj?grades=9&page=100',2,'Concurrent dispatch stopped'),
('https://www.athletic.net/TrackAndField/rankings/list/157372/f/100m?grades=10&page=103',2,'Concurrent dispatch stopped'),
('https://www.athletic.net/CrossCountry/rankings/list/80089/m/5000?grades=9&page=449',2,'Concurrent dispatch stopped'),
('https://www.athletic.net/CrossCountry/rankings/list/85948/f/5000?grades=10&page=338',3,'Concurrent dispatch stopped'),
('https://www.athletic.net/CrossCountry/rankings/list/80089/m/5000?grades=10&page=514',2,'Concurrent dispatch stopped'),
('https://www.athletic.net/CrossCountry/rankings/list/85948/m/5000?grades=10&page=240',1,'Concurrent dispatch stopped'),
('https://www.athletic.net/TrackAndField/rankings/list/157372/m/100m?grades=10&page=80',2,'Concurrent dispatch stopped'),
('https://www.athletic.net/CrossCountry/rankings/list/85948/m/5000?grades=12&page=214',1,'Concurrent dispatch stopped')
), previous AS (
 SELECT p.* FROM slate_athletic.browser_pages p JOIN expected e USING(url)
 WHERE p.status='blocked' AND p.reason=e.detail AND p.requests=e.amount AND p.receipt IS NULL
 AND p.attempts=1 AND (p.priority=4 OR (p.url='https://www.athletic.net/TrackAndField/rankings/list/157372/m/1500m?grades=10' AND p.priority BETWEEN 5 AND 7)) AND p.state='' AND slate_athletic.class_eligible(p.url) AND p.started >= timestamptz '2026-12-18 21:15:46+00'
 AND p.finished BETWEEN timestamptz '2026-12-18 21:16:10+00' AND timestamptz '2026-12-18 21:16:13+00'
 AND (p.url='https://www.athletic.net/TrackAndField/rankings/list/157372/m/1500m?grades=10' OR EXISTS (SELECT FROM slate_athletic.browser_pages s WHERE s.status='saved'
 AND split_part(s.url,'&page=',1)=split_part(p.url,'&page=',1)
 AND s.receipt->>'next_page'=split_part(p.url,'&page=',2))) FOR UPDATE OF p
), archived AS (
 INSERT INTO slate_athletic.canceled_group(url,prior_attempt) SELECT url,to_jsonb(previous) FROM previous
 WHERE (SELECT count(*) FROM previous)=20 ON CONFLICT DO NOTHING RETURNING url
)
UPDATE slate_athletic.browser_pages SET status='pending',started=NULL,finished=NULL,attempts=0,reason=NULL
WHERE url IN (SELECT url FROM archived)";
const XC449: &str = r"WITH expected(url,amount,detail) AS (VALUES
('https://www.athletic.net/CrossCountry/rankings/list/80089/m/5000?grades=9&page=449',16,'Resource failed: XHR net::ERR_ABORTED'),
('https://www.athletic.net/TrackAndField/rankings/list/157372/f/lj?grades=10&page=95',10,'Concurrent dispatch stopped'),
('https://www.athletic.net/TrackAndField/rankings/list/157372/f/100m?grades=10&page=103',12,'Concurrent dispatch stopped'),
('https://www.athletic.net/CrossCountry/rankings/list/85948/f/5000?grades=10&page=338',16,'Concurrent dispatch stopped'),
('https://www.athletic.net/CrossCountry/rankings/list/85948/m/5000?grades=10&page=240',15,'Concurrent dispatch stopped'),
('https://www.athletic.net/TrackAndField/rankings/list/157372/f/1600m?grades=9&page=158',11,'Concurrent dispatch stopped'),
('https://www.athletic.net/TrackAndField/rankings/list/157372/f/lj?grades=9&page=100',10,'Concurrent dispatch stopped'),
('https://www.athletic.net/CrossCountry/rankings/list/80089/m/5000?grades=10&page=514',13,'Concurrent dispatch stopped'),
('https://www.athletic.net/CrossCountry/rankings/list/80089/m/5000?grades=11&page=404',15,'Concurrent dispatch stopped'),
('https://www.athletic.net/CrossCountry/rankings/list/85948/m/5000?grades=9&page=151',12,'Concurrent dispatch stopped'),
('https://www.athletic.net/TrackAndField/rankings/list/157372/f/100m?grades=9&page=113',11,'Concurrent dispatch stopped'),
('https://www.athletic.net/TrackAndField/rankings/list/157372/f/1600m?grades=10&page=144',10,'Concurrent dispatch stopped'),
('https://www.athletic.net/TrackAndField/rankings/list/157372/f/800m?grades=9&page=93',10,'Concurrent dispatch stopped'),
('https://www.athletic.net/TrackAndField/rankings/list/157372/m/100m?grades=10&page=80',10,'Concurrent dispatch stopped'),
('https://www.athletic.net/TrackAndField/rankings/list/157372/m/100m?grades=9&page=21',10,'Concurrent dispatch stopped'),
('https://www.athletic.net/TrackAndField/rankings/list/157372/m/1500m?grades=10',10,'Concurrent dispatch stopped'),
('https://www.athletic.net/CrossCountry/rankings/list/85948/m/5000?grades=12&page=214',13,'Concurrent dispatch stopped'),
('https://www.athletic.net/TrackAndField/rankings/list/157372/f/800m?grades=10&page=98',10,'Concurrent dispatch stopped'),
('https://www.athletic.net/TrackAndField/rankings/list/168416/f/100m?grades=10&page=356',10,'Concurrent dispatch stopped'),
('https://www.athletic.net/TrackAndField/rankings/list/168416/m/800m?grades=10&page=263',10,'Concurrent dispatch stopped')
), previous AS (
 SELECT p.* FROM slate_athletic.browser_pages p JOIN expected e USING(url)
 WHERE p.status='blocked' AND p.reason=e.detail AND EXISTS(SELECT FROM slate_athletic.canceled_group g WHERE g.url=p.url AND p.requests=e.amount+(g.prior_attempt->>'requests')::int) AND p.receipt IS NULL
 AND p.attempts=1 AND (p.priority=4 OR (p.url='https://www.athletic.net/TrackAndField/rankings/list/157372/m/1500m?grades=10' AND p.priority BETWEEN 5 AND 7)) AND p.state='' AND slate_athletic.class_eligible(p.url) AND p.started >= timestamptz '2026-12-18 21:20:04+00'
 AND p.finished BETWEEN timestamptz '2026-12-18 21:21:08+00' AND timestamptz '2026-12-18 21:21:11+00'
 AND (p.url='https://www.athletic.net/TrackAndField/rankings/list/157372/m/1500m?grades=10' OR EXISTS (SELECT FROM slate_athletic.browser_pages s WHERE s.status='saved'
 AND split_part(s.url,'&page=',1)=split_part(p.url,'&page=',1)
 AND s.receipt->>'next_page'=split_part(p.url,'&page=',2))) FOR UPDATE OF p
), archived AS (
 INSERT INTO slate_athletic.canceled_retry(url,prior_attempt) SELECT url,to_jsonb(previous) FROM previous
 WHERE (SELECT count(*) FROM previous)=20 ON CONFLICT DO NOTHING RETURNING url
)
UPDATE slate_athletic.browser_pages SET status='pending',started=NULL,finished=NULL,attempts=0,reason=NULL
WHERE url IN (SELECT url FROM archived)";
const TRACK21: &str = r"WITH expected(url,amount,detail) AS (VALUES
('https://www.athletic.net/TrackAndField/rankings/list/157372/f/100m?grades=9&page=114',2,'Concurrent dispatch stopped'),
('https://www.athletic.net/TrackAndField/rankings/list/157372/f/1600m?grades=10&page=146',0,'Concurrent dispatch stopped'),
('https://www.athletic.net/TrackAndField/rankings/list/157372/f/1600m?grades=9&page=160',0,'Concurrent dispatch stopped'),
('https://www.athletic.net/TrackAndField/rankings/list/157372/f/800m?grades=10&page=99',3,'Concurrent dispatch stopped'),
('https://www.athletic.net/TrackAndField/rankings/list/157372/m/100m?grades=9&page=21',10,'Unpaced WebSocket handshake'),
('https://www.athletic.net/TrackAndField/rankings/list/157372/m/1500m?grades=10',9,'Concurrent dispatch stopped'),
('https://www.athletic.net/TrackAndField/rankings/list/168416/f/100m?grades=10&page=356',8,'Concurrent dispatch stopped'),
('https://www.athletic.net/TrackAndField/rankings/list/168416/m/800m?grades=10&page=263',8,'Concurrent dispatch stopped')
), previous AS (
 SELECT p.* FROM slate_athletic.browser_pages p JOIN expected e USING(url)
 LEFT JOIN slate_athletic.canceled_retry a ON a.url=p.url
 WHERE p.status='blocked' AND p.reason=e.detail AND p.receipt IS NULL
 AND p.requests=e.amount+coalesce((a.prior_attempt->>'requests')::int,0)
 AND ((p.priority=3 AND a.prior_attempt->>'status'='blocked') OR (p.priority=4 AND a.url IS NULL))
 AND p.attempts=1 AND p.state='' AND slate_athletic.class_eligible(p.url)
 AND p.started >= timestamptz '2026-12-18 23:29:43+00'
 AND p.finished BETWEEN timestamptz '2026-12-18 23:29:51+00' AND timestamptz '2026-12-18 23:29:52+00'
 AND (p.url='https://www.athletic.net/TrackAndField/rankings/list/157372/m/1500m?grades=10' OR EXISTS(
 SELECT FROM slate_athletic.browser_pages s WHERE s.status='saved'
 AND split_part(s.url,'&page=',1)=split_part(p.url,'&page=',1)
 AND s.receipt->>'next_page'=split_part(p.url,'&page=',2))) FOR UPDATE OF p
), archived AS (
 INSERT INTO slate_athletic.reviewed_socket_stop(url,prior_attempt) SELECT url,to_jsonb(previous) FROM previous
 WHERE (SELECT count(*) FROM previous)=8 ON CONFLICT DO NOTHING RETURNING url
)
UPDATE slate_athletic.browser_pages SET priority=3,status='pending',started=NULL,finished=NULL,attempts=0,reason=NULL
WHERE url IN (SELECT url FROM archived)";
const CHROME7310: &str = r"WITH expected(url,amount,detail) AS (VALUES
('https://www.athletic.net/TrackAndField/rankings/list/157372/m/100m?grades=9&page=62',2,'Chrome declined a command'),
('https://www.athletic.net/TrackAndField/rankings/list/157372/f/100m?grades=11&page=38',3,'Concurrent dispatch stopped'),
('https://www.athletic.net/TrackAndField/rankings/list/157372/f/100m?grades=10&page=135',1,'Concurrent dispatch stopped'),
('https://www.athletic.net/TrackAndField/rankings/list/157372/f/800m?grades=10&page=148',4,'Concurrent dispatch stopped'),
('https://www.athletic.net/TrackAndField/rankings/list/157372/m/100m?grades=10&page=109',3,'Concurrent dispatch stopped'),
('https://www.athletic.net/TrackAndField/rankings/list/157372/f/100m?grades=12&page=32',0,'Concurrent dispatch stopped'),
('https://www.athletic.net/CrossCountry/rankings/list/85948/m/5000?grades=10&page=284',1,'Concurrent dispatch stopped'),
('https://www.athletic.net/CrossCountry/rankings/list/85948/m/5000?grades=9&page=200',1,'Concurrent dispatch stopped'),
('https://www.athletic.net/TrackAndField/rankings/list/157372/f/lj?grades=10&page=129',3,'Concurrent dispatch stopped'),
('https://www.athletic.net/CrossCountry/rankings/list/85948/m/5000?grades=12&page=257',2,'Concurrent dispatch stopped'),
('https://www.athletic.net/TrackAndField/rankings/list/157372/f/lj?grades=9&page=136',1,'Concurrent dispatch stopped'),
('https://www.athletic.net/TrackAndField/rankings/list/157372/f/800m?grades=9&page=131',0,'Concurrent dispatch stopped'),
('https://www.athletic.net/TrackAndField/rankings/list/168416/f/100m?grades=10&page=395',0,'Concurrent dispatch stopped'),
('https://www.athletic.net/TrackAndField/rankings/list/157372/f/1mile?grades=11',24,'Concurrent dispatch stopped'),
('https://www.athletic.net/CrossCountry/rankings/list/80089/f/5000?grades=12&page=57',0,'Concurrent dispatch stopped'),
('https://www.athletic.net/CrossCountry/rankings/list/80089/m/5000?grades=12&page=52',0,'Concurrent dispatch stopped'),
('https://www.athletic.net/TrackAndField/rankings/list/157372/f/1600m?grades=11&page=13',3,'Concurrent dispatch stopped'),
('https://www.athletic.net/TrackAndField/rankings/list/157372/f/1600m?grades=12&page=12',3,'Concurrent dispatch stopped'),
('https://www.athletic.net/TrackAndField/rankings/list/168416/m/800m?grades=10&page=303',2,'Concurrent dispatch stopped')
), prior AS (
 SELECT p.* FROM slate_athletic.browser_pages p JOIN expected e USING(url)
 WHERE p.status='blocked' AND p.reason=e.detail AND p.receipt IS NULL AND p.attempts=1
 AND p.requests=e.amount AND p.finished BETWEEN timestamptz '2026-12-19 16:40:43+00' AND timestamptz '2026-12-19 16:40:45+00'
 AND slate_athletic.class_eligible(p.url) FOR UPDATE OF p
), archived AS (
 INSERT INTO slate_athletic.reviewed_chrome_stop(url,prior_attempt) SELECT url,to_jsonb(prior) FROM prior
 WHERE (SELECT count(*) FROM prior)=19 ON CONFLICT DO NOTHING RETURNING url
)
UPDATE slate_athletic.browser_pages SET status='pending',started=NULL,finished=NULL,attempts=0,reason=NULL
WHERE url IN (SELECT url FROM archived)";
const CHROME8559: &str = r"WITH expected(url,amount,detail) AS (VALUES
('https://www.athletic.net/CrossCountry/rankings/list/85948/m/5000?grades=10&page=390',2,'Chrome declined a command (expired interception, code -32602)'),
('https://www.athletic.net/CrossCountry/rankings/list/85948/m/5000?grades=9&page=318',2,'Concurrent dispatch stopped'),
('https://www.athletic.net/TrackAndField/rankings/list/157372/f/100m?grades=10&page=214',0,'Concurrent dispatch stopped'),
('https://www.athletic.net/TrackAndField/rankings/list/157372/f/100m?grades=11&page=127',1,'Concurrent dispatch stopped'),
('https://www.athletic.net/CrossCountry/rankings/list/85948/m/5000?grades=12&page=360',1,'Concurrent dispatch stopped'),
('https://www.athletic.net/TrackAndField/rankings/list/157372/f/100m?grades=12&page=130',1,'Concurrent dispatch stopped'),
('https://www.athletic.net/TrackAndField/rankings/list/157372/f/100m?grades=9&page=237',0,'Concurrent dispatch stopped'),
('https://www.athletic.net/TrackAndField/rankings/list/157372/f/lj?grades=10&page=141',3,'Concurrent dispatch stopped'),
('https://www.athletic.net/CrossCountry/rankings/list/80089/f/5000?grades=12&page=197',1,'Concurrent dispatch stopped'),
('https://www.athletic.net/TrackAndField/rankings/list/157372/f/800m?grades=9&page=143',3,'Concurrent dispatch stopped'),
('https://www.athletic.net/CrossCountry/rankings/list/80089/m/5000?grades=12&page=161',0,'Concurrent dispatch stopped'),
('https://www.athletic.net/TrackAndField/rankings/list/157372/f/1600m?grades=11&page=135',0,'Concurrent dispatch stopped')
), prior AS (
 SELECT p.* FROM slate_athletic.browser_pages p JOIN expected e USING(url)
 WHERE p.status='blocked' AND p.reason=e.detail AND p.receipt IS NULL AND p.attempts=1
 AND p.requests=e.amount AND p.finished BETWEEN timestamptz '2026-12-19 16:55:15+00' AND timestamptz '2026-12-19 16:55:16+00'
 AND slate_athletic.class_eligible(p.url) FOR UPDATE OF p
), archived AS (
 INSERT INTO slate_athletic.reviewed_chrome_stop(url,prior_attempt) SELECT url,to_jsonb(prior) FROM prior
 WHERE (SELECT count(*) FROM prior)=12 ON CONFLICT DO NOTHING RETURNING url
)
UPDATE slate_athletic.browser_pages SET status='pending',started=NULL,finished=NULL,attempts=0,reason=NULL
WHERE url IN (SELECT url FROM archived)";
const CHROME8897: &str = r"WITH expected(url,amount,detail) AS (VALUES
('https://www.athletic.net/TrackAndField/rankings/list/168416/f/100m?grades=10&page=409',2,'Chrome canceled an unanswered pagination XHR'),
('https://www.athletic.net/TrackAndField/rankings/list/157372/f/lj?grades=9&page=151',3,'Concurrent dispatch stopped'),
('https://www.athletic.net/CrossCountry/rankings/list/80089/f/5000?grades=12&page=222',0,'Concurrent dispatch stopped'),
('https://www.athletic.net/CrossCountry/rankings/list/85948/m/5000?grades=10&page=409',0,'Concurrent dispatch stopped'),
('https://www.athletic.net/CrossCountry/rankings/list/85948/m/5000?grades=12&page=383',0,'Concurrent dispatch stopped'),
('https://www.athletic.net/TrackAndField/rankings/list/157372/f/100m?grades=9&page=251',2,'Concurrent dispatch stopped'),
('https://www.athletic.net/TrackAndField/rankings/list/168416/m/800m?grades=10&page=317',3,'Concurrent dispatch stopped'),
('https://www.athletic.net/TrackAndField/rankings/list/157372/f/800m?grades=12',66,'Concurrent dispatch stopped'),
('https://www.athletic.net/TrackAndField/rankings/list/157372/f/lj?grades=11',66,'Concurrent dispatch stopped'),
('https://www.athletic.net/TrackAndField/rankings/list/157372/f/lj?grades=12',67,'Concurrent dispatch stopped'),
('https://www.athletic.net/CrossCountry/rankings/list/80089/m/5000?grades=12&page=184',1,'Concurrent dispatch stopped'),
('https://www.athletic.net/CrossCountry/rankings/list/85948/m/5000?grades=9&page=345',0,'Concurrent dispatch stopped'),
('https://www.athletic.net/TrackAndField/rankings/list/157372/f/100m?grades=10&page=228',2,'Concurrent dispatch stopped'),
('https://www.athletic.net/TrackAndField/rankings/list/157372/f/100m?grades=11&page=140',2,'Concurrent dispatch stopped'),
('https://www.athletic.net/TrackAndField/rankings/list/157372/f/800m?grades=11&page=22',2,'Concurrent dispatch stopped'),
('https://www.athletic.net/TrackAndField/rankings/list/157372/m/100m?grades=9&page=75',4,'Concurrent dispatch stopped')
), prior AS (
 SELECT p.* FROM slate_athletic.browser_pages p JOIN expected e USING(url)
 WHERE p.status='blocked' AND p.reason=e.detail AND p.receipt IS NULL AND p.attempts=1
 AND p.requests=e.amount AND p.finished BETWEEN timestamptz '2026-12-20 15:51:07+00' AND timestamptz '2026-12-20 15:51:08+00'
 AND slate_athletic.class_eligible(p.url) FOR UPDATE OF p
), archived AS (
 INSERT INTO slate_athletic.reviewed_pagination_stop(url,prior_attempt) SELECT url,to_jsonb(prior) FROM prior
 WHERE (SELECT count(*) FROM prior)=16 ON CONFLICT DO NOTHING RETURNING url
)
UPDATE slate_athletic.browser_pages SET status='pending',started=NULL,finished=NULL,attempts=0,reason=NULL
WHERE url IN (SELECT url FROM archived)";
fn applying(mode: Option<&str>) -> bool {
    matches!(
        mode,
        Some(
            "release-reviewed"
                | "resume-cancellation"
                | "resume-reviewed-xc67"
                | "resume-reviewed-xc233"
                | "resume-reviewed-xc252"
                | "resume-reviewed-xc247"
                | "resume-reviewed-xc191"
                | "resume-reviewed-xc212"
                | "resume-reviewed-xc249"
                | "resume-reviewed-track344"
                | "resume-reviewed-track356"
                | "resume-reviewed-xc449"
                | "resume-reviewed-track21"
                | "resume-reviewed-7310"
                | "resume-reviewed-8559"
                | "resume-reviewed-8897"
        )
    )
}
async fn local_connection() -> Result<PgConnection> {
    let opts = PgConnectOptions::from_str(&std::env::var("DATABASE_URL")?)
        .map_err(|_| anyhow::anyhow!("Invalid local connection"))?;
    ensure!(
        opts.get_socket().is_some() || matches!(opts.get_host(), "localhost" | "127.0.0.1" | "::1"),
        "Local only"
    );
    Ok(PgConnection::connect_with(&opts).await?)
}
#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    dotenvy::from_path(
        std::env::args()
            .nth(1)
            .ok_or_else(|| anyhow::anyhow!("Local settings required"))?,
    )
    .map_err(|_| anyhow::anyhow!("Invalid local settings"))?;
    let mode = std::env::args().nth(2);
    let apply = applying(mode.as_deref());
    let (saved, held, query) = match mode.as_deref() {
        Some("check-reviewed-8897" | "resume-reviewed-8897") => (8897, 16, CHROME8897),
        Some("check-reviewed-8559" | "resume-reviewed-8559") => (8559, 12, CHROME8559),
        Some("check-reviewed-7310" | "resume-reviewed-7310") => (7310, 19, CHROME7310),
        Some("check-reviewed-track21" | "resume-reviewed-track21") => (6324, 8, TRACK21),
        Some("check-reviewed-xc449" | "resume-reviewed-xc449") => (6306, 20, XC449),
        Some("check-reviewed-track356" | "resume-reviewed-track356") => (6306, 20, TRACK356),
        Some("check-reviewed-track344" | "resume-reviewed-track344") => (5823, 17, TRACK344),
        Some("check-reviewed-xc249" | "resume-reviewed-xc249") => (5185, 13, XC249),
        Some("check-reviewed-xc212" | "resume-reviewed-xc212") => (4758, 20, XC212),
        Some("check-reviewed-xc191" | "resume-reviewed-xc191") => (4411, 8, XC191),
        Some("check-reviewed-xc247" | "resume-reviewed-xc247") => (4208, 20, XC247),
        Some("check-reviewed-xc252" | "resume-reviewed-xc252") => (2821, 17, XC252),
        Some("check-reviewed-xc233" | "resume-reviewed-xc233") => (2172, 8, PAGINATION),
        Some("check-reviewed-xc67" | "resume-reviewed-xc67") => (2100, 8, BETWEEN_BATCHES),
        Some("check-cancellation" | "resume-cancellation") => (1250, 8, CANCELLATION),
        _ => (877, 4, RESTORE),
    };
    let mut db = local_connection().await?;
    let mut tx = db.begin().await?;
    let phase: String = sqlx::query_scalar(
        "SELECT phase FROM slate_athletic.browser_control WHERE id=1 FOR UPDATE",
    )
    .fetch_one(&mut *tx)
    .await?;
    let counts:(i64,i64,i64)=sqlx::query_as("SELECT count(*) FILTER(WHERE status='saved'),count(*) FILTER(WHERE status='blocked'),count(*) FILTER(WHERE status='running') FROM slate_athletic.browser_pages").fetch_one(&mut *tx).await?;
    ensure!(
        phase == "stopped" && counts == (saved, held, 0),
        "Unexpected queue state"
    );
    if query == CHROME8897 {
        sqlx::query("CREATE TABLE IF NOT EXISTS slate_athletic.reviewed_pagination_stop(url text PRIMARY KEY, prior_attempt jsonb NOT NULL,archived_at timestamptz NOT NULL DEFAULT now())").execute(&mut *tx).await?;
    } else if query == CHROME7310 {
        sqlx::query("CREATE TABLE IF NOT EXISTS slate_athletic.reviewed_chrome_stop(url text PRIMARY KEY, prior_attempt jsonb NOT NULL,archived_at timestamptz NOT NULL DEFAULT now())").execute(&mut *tx).await?;
    } else if query == TRACK21 {
        sqlx::query("CREATE TABLE IF NOT EXISTS slate_athletic.reviewed_socket_stop(url text PRIMARY KEY, prior_attempt jsonb NOT NULL,archived_at timestamptz NOT NULL DEFAULT now())").execute(&mut *tx).await?;
    } else if query == XC449 {
        sqlx::query("CREATE TABLE IF NOT EXISTS slate_athletic.canceled_retry(url text PRIMARY KEY, prior_attempt jsonb NOT NULL,archived_at timestamptz NOT NULL DEFAULT now())").execute(&mut *tx).await?;
    } else if query == RESTORE {
        sqlx::query("CREATE TABLE IF NOT EXISTS slate_athletic.unissued_pages(url text PRIMARY KEY, prior_attempt jsonb NOT NULL,archived_at timestamptz NOT NULL DEFAULT now())").execute(&mut *tx).await?;
    } else {
        sqlx::query("CREATE TABLE IF NOT EXISTS slate_athletic.canceled_group(url text PRIMARY KEY, prior_attempt jsonb NOT NULL,archived_at timestamptz NOT NULL DEFAULT now())").execute(&mut *tx).await?;
    }
    let n = sqlx::query(query).execute(&mut *tx).await?.rows_affected();
    ensure!(
        n == u64::try_from(held)?,
        "No complete matching set of reviewed reservations"
    );
    let intact: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM slate_athletic.browser_pages WHERE status='saved'",
    )
    .fetch_one(&mut *tx)
    .await?;
    ensure!(intact == saved, "Saved count changed");
    sqlx::query("UPDATE slate_athletic.browser_control SET phase='ready',updated=now() WHERE id=1")
        .execute(&mut *tx)
        .await?;
    if apply {
        tx.commit().await?;
    } else {
        tx.rollback().await?;
    }
    db.close().await?;
    println!("Saved pages {intact} | reviewed reservations {n} | applied {apply}");
    Ok(())
}
