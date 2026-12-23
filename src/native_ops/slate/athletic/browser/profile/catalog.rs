use super::{Profile, capture, expression, queue};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use sqlx::{Connection, PgConnection};
use std::time::Duration;
use tokio::time::{Instant, timeout};
use url::Url;

const PICK: &str = r"WITH next AS (
 SELECT sport,category,label FROM slate_athletic.ranking_menu
 WHERE status='pending' AND sport=$1 ORDER BY CASE category WHEN 'Standard' THEN 0 WHEN 'Unified' THEN 1 WHEN 'Ambulatory' THEN 2 WHEN 'Wheelchair' THEN 3 ELSE 4 END,priority,label LIMIT 1 FOR UPDATE)
 UPDATE slate_athletic.ranking_menu m SET status='running',updated=now() FROM next n
 WHERE (m.sport,m.category,m.label)=(n.sport,n.category,n.label)
 RETURNING m.category,m.label";

const EXPAND: &str = r"WITH roots AS (
 SELECT 'https://www.athletic.net/TrackAndField/rankings/list/'||division||'/'||
 CASE sex WHEN 'Boys' THEN 'm' ELSE 'f' END||'/'||$2||'?grades='||grade||$3 AS url,
 CASE WHEN season IN(2025,2026) THEN 6 WHEN season=2027 THEN 42 ELSE 7+2024-season END AS priority
 FROM slate_athletic.season_discovery CROSS JOIN generate_series(9,12) AS s(grade) WHERE discipline=$1 AND sex IN ('Boys','Girls')
 AND season BETWEEN 1900 AND 2100
), known AS (
 SELECT split_part(url,'&page=',1) AS root FROM slate_athletic.browser_pages WHERE url LIKE '%/TrackAndField/rankings/list/%'
 UNION SELECT split_part(replace(url,'?page=1&','?'),'&page=',1) FROM slate_athletic.pages WHERE url LIKE '%/TrackAndField/rankings/list/%'
)
INSERT INTO slate_athletic.browser_pages(url,state,priority) SELECT url,'',priority FROM roots WHERE NOT EXISTS (SELECT FROM known WHERE root=url) ON CONFLICT DO NOTHING";

fn route(source: &str, raw: &str, category: &str) -> Option<(String, String)> {
    if !queue::route(raw) || !raw.contains("/TrackAndField/rankings/list/") {
        return None;
    }
    let old = Url::parse(source).ok()?;
    let new = Url::parse(raw).ok()?;
    let (head, code) = new.path().rsplit_once('/')?;
    if old.path().rsplit_once('/')?.0 != head || code.len() > 30 {
        return None;
    }
    let get = |url: &Url, key: &str| {
        url.query_pairs()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.into_owned())
    };
    if get(&new, "grades") != get(&old, "grades") {
        return None;
    }
    let kind = get(&new, "eventType").filter(|v| v != "0");
    if kind.is_none() != (category == "Standard") {
        return None;
    }
    Some((
        code.to_string(),
        kind.map_or_else(String::new, |v| format!("&eventType={v}")),
    ))
}
fn selection(label: &str, category: &str, action: &str) -> String {
    format!(
        r#"(()=>{{
                    if(({})!=='signed')return null;
                    const label={},group={},step={};
                    const visible=n=>!!n?.getClientRects().length;
                    const text=n=>n?.innerText?.trim().replace(/\s+/g,' ')||'';
                    const all=s=>[...document.querySelectorAll(s)].filter(visible);
                    const buttons=all('button');
                    const active=buttons.find(b=>text(b)===group&&(b.classList.contains('active')||b.getAttribute('aria-pressed')==='true'));
                    const apply=()=>buttons.find(b=>text(b).startsWith('Update Filter')&&!b.disabled)?.click();
                    const matches=all('h3').some(h=>text(h).includes('Track & Field Performance List')&&text(h).split('|').at(-1).trim()===label);
                    if(step==='start'&&!active){{
                        const change=buttons.find(b=>text(b)===group&&!b.disabled);
                        if(!change)return ['missing'];
                        change.click();apply();return ['group'];
                    }}
                    if(!active)return [step];
                    if(matches)return ['done',location.href];
                    if(step==='start'||step==='group'){{
                        const el=all('input[role="combobox"]')[0];
                        if(!el)return ['missing'];
                        el.focus({{preventScroll:true}});
                        if(!visible(document.querySelector('[role="listbox"]')))el.dispatchEvent(new MouseEvent('mousedown',{{bubbles:true,button:0}}));
                        Object.getOwnPropertyDescriptor(HTMLInputElement.prototype,'value').set.call(el,label);
                        el.dispatchEvent(new Event('input',{{bubbles:true}}));return ['select'];
                    }}
                    if(step==='select'){{
                        const item=all('[role="option"]').find(n=>text(n)===label&&n.getAttribute('aria-disabled')!=='true');
                        if(item){{item.click();apply();return ['result']}}
                    }}
                    return [step];
                }})()"#,
        capture::ACCESS,
        json!(label),
        json!(category),
        json!(action)
    )
}
impl Profile {
    async fn choose(
        &mut self,
        source: &str,
        category: &str,
        label: &str,
    ) -> Result<Option<String>> {
        if self.gate.count > 0 {
            self.gate.begin_pagination()?;
        }
        let mut progress = Instant::now();
        let mut action = "start";
        let mut since = Instant::now();
        let mut last = String::new();
        let mut inspected = None;
        loop {
            let now = Instant::now();
            if self.dispatch(now, &mut progress).await? {
                continue;
            }
            if inspected.is_none_or(|t| now.duration_since(t) >= Duration::from_millis(160)) {
                inspected = Some(now);
                let script = selection(label, category, action);
                let result = self
                    .call(expression(script))
                    .await?
                    .result
                    .value
                    .context("Menu sign-in unavailable")?;
                let stage = result
                    .get(0)
                    .and_then(Value::as_str)
                    .context("Menu access check failed")?;
                let settled = self.gate.data_settled()
                    || (self.gate.count == 0 && self.gate.pending_count() == 0);
                if stage == "done" && settled {
                    let page = result
                        .get(1)
                        .and_then(Value::as_str)
                        .context("No menu location")?;
                    if last == page && route(source, page, category).is_some() {
                        return Ok(Some(last));
                    }
                    page.clone_into(&mut last);
                } else {
                    last.clear();
                }
                if stage != action && stage != "done" {
                    action = match stage {
                        "group" => "group",
                        "select" => "select",
                        "result" => "result",
                        "missing" => "missing",
                        _ => anyhow::bail!("Unexpected menu state"),
                    };
                    since = Instant::now();
                }
                if settled
                    && since.elapsed()
                        > Duration::from_secs(if action == "select" || action == "missing" {
                            4
                        } else {
                            15
                        })
                {
                    return Ok(None);
                }
            }
            if let Ok(value) = timeout(Duration::from_millis(40), self.receive()).await {
                drop(value?);
            }
        }
    }
    pub(in super::super) async fn menu_step(
        &mut self,
        db: &mut PgConnection,
    ) -> Result<Option<Value>> {
        let Some((id, source, sport)) = self.menu.take() else {
            return Ok(None);
        };
        let mut tx = db.begin().await?;
        let phase: String = sqlx::query_scalar(
            "SELECT phase FROM slate_athletic.browser_control WHERE id=1 FOR UPDATE",
        )
        .fetch_one(&mut *tx)
        .await?;
        ensure!(phase == "ready", "Menu cannot start while paused");
        let available: bool =
            sqlx::query_scalar("SELECT to_regclass('slate_athletic.ranking_menu') IS NOT NULL")
                .fetch_one(&mut *tx)
                .await?;
        let task: Option<(String, String)> = if available {
            sqlx::query_as(PICK)
                .bind(&sport)
                .fetch_optional(&mut *tx)
                .await?
        } else {
            None
        };
        let Some((category, label)) = task else {
            tx.commit().await?;
            self.close_owned(id).await?;
            return Ok(None);
        };
        sqlx::query(
            "UPDATE slate_athletic.browser_control SET phase='running',updated=now() WHERE id=1",
        )
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        let result = timeout(
            Duration::from_secs(90),
            self.choose(&source, &category, &label),
        )
        .await
        .context("Menu deadline")
        .and_then(std::convert::identity);
        let mut tx = db.begin().await?;
        let (status, reason, evidence) = match result {
            Ok(Some(url)) => ("resolved", String::new(), Some(url)),
            Ok(None) => ("review", "No matching published route".to_owned(), None),
            Err(e) => ("blocked", e.to_string(), None),
        };
        let added = if let Some(raw) = &evidence {
            let (code, filter) = route(&source, raw, &category).context("Menu location changed")?;
            sqlx::query(EXPAND)
                .bind(&sport)
                .bind(code)
                .bind(filter)
                .execute(&mut *tx)
                .await?
                .rows_affected()
        } else {
            0
        };
        sqlx::query("UPDATE slate_athletic.ranking_menu SET status=$4,evidence=$5,reason=$6,updated=now() WHERE sport=$1 AND category=$2 AND label=$3 AND status='running'").bind(&sport).bind(&category).bind(&label).bind(status).bind(evidence).bind(&reason).execute(&mut *tx).await?;
        let blocked = status == "blocked";
        sqlx::query("UPDATE slate_athletic.browser_control SET phase=$1,updated=now() WHERE id=1")
            .bind(if blocked { "stopped" } else { "ready" })
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        if blocked {
            self.close_owned(id).await?;
        } else {
            self.menu = Some((id, source, sport.clone()));
        }
        Ok(Some(
            json!({"kind":"directory","phase":if blocked{"stopped"}else{"saved"},"status":status,"sport":sport,"category":category,"label":label,"added":added,"reason":reason,"requests":self.gate.count}),
        ))
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn given_visible_track_option_when_expanding_then_reject_wrong_grade_division_and_group() {
        let source = queue::TRIAL;
        let link = "https://www.athletic.net/TrackAndField/rankings/list/168416/f/hj?grades=10&eventType=2";
        assert_eq!(
            route(source, link, "Unified"),
            Some(("hj".into(), "&eventType=2".into()))
        );
        assert_eq!(route(source, link, "Standard"), None);
        assert_eq!(
            route(source, &link.replace("168416", "123"), "Unified"),
            None
        );
        assert_eq!(
            route(source, &link.replace("grades=10", "grades=12"), "Unified"),
            None
        );
    }

    #[tokio::test]
    #[ignore = "requires local PostgreSQL and SLATE_TEST_ENV"]
    async fn given_menu_route_when_expanding_twice_then_schedule_each_new_filter_once() -> Result<()>
    {
        dotenvy::from_path(std::env::var("SLATE_TEST_ENV")?)
            .map_err(|_| anyhow::anyhow!("Test configuration"))?;
        let mut db = super::super::super::connect().await?;
        let mut tx = db.begin().await?;
        sqlx::raw_sql("CREATE TEMP TABLE browser_pages(url text primary key,state text,priority int) ON COMMIT DROP;
        CREATE TEMP TABLE pages(url text) ON COMMIT DROP;
        CREATE TEMP TABLE season_discovery(discipline text,division int,season int,sex text) ON COMMIT DROP;
        CREATE TEMP TABLE ranking_menu(sport text,category text,label text,priority int,status text,updated timestamptz) ON COMMIT DROP;
        INSERT INTO pg_temp.ranking_menu VALUES('Outdoor','Standard','High Jump',0,'pending',now());
        INSERT INTO pg_temp.season_discovery VALUES('Outdoor',168416,2026,'Girls'),('Outdoor',168416,2026,'Boys'),('Indoor',173005,2026,'Boys'),('Outdoor',144228,2024,'Girls');
        INSERT INTO pg_temp.pages VALUES ('https://www.athletic.net/TrackAndField/rankings/list/168416/f/hj?grades=11&page=2');").execute(&mut *tx).await?;
        let query = PICK.replace("slate_athletic.", "pg_temp.");
        let picked: (String, String) = sqlx::query_as(sqlx::AssertSqlSafe(query.as_str()))
            .bind("Outdoor")
            .fetch_one(&mut *tx)
            .await?;
        assert_eq!(picked, ("Standard".into(), "High Jump".into()));
        let query = EXPAND.replace("slate_athletic.", "pg_temp.");
        for (filter, count) in [("", 11), ("", 0), ("&eventType=2", 12)] {
            assert_eq!(
                sqlx::query(sqlx::AssertSqlSafe(query.as_str()))
                    .bind("Outdoor")
                    .bind("hj")
                    .bind(filter)
                    .execute(&mut *tx)
                    .await?
                    .rows_affected(),
                count
            );
        }
        tx.rollback().await?;
        db.close().await?;
        Ok(())
    }
}
