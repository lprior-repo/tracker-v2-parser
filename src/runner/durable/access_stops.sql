SELECT p.id, p.url, p.attempts, p.cursor, p.last_error,
       NOT EXISTS (
           SELECT 1 FROM durable_page_operations d JOIN durable_page_attempts a USING (operation_id)
           WHERE d.page_id=p.id AND (a.capture IS NOT NULL OR a.parsed IS NOT NULL)
       ) AND NOT EXISTS (
           SELECT 1 FROM durable_page_receipts r WHERE r.page_id=p.id
       ) AND NOT EXISTS (
           SELECT 1 FROM durable_page_operations d JOIN durable_wire_requests w USING (operation_id)
           WHERE d.page_id=p.id
       ) AS no_remote_evidence,
       CASE WHEN $2::boolean THEN (
           SELECT w.status FROM durable_page_operations d JOIN durable_wire_requests w USING (operation_id)
           WHERE d.page_id=p.id AND w.source=p.source AND w.origin=p.cursor->>'access_stop_url'
             AND w.status IN (401,402,403,429,451)
           ORDER BY w.started_at, w.wire_id LIMIT 1
       ) END AS wire_status
FROM scrape_pages p
WHERE p.source=$1 AND p.status='blocked' AND p.cursor->>'kind'<>'contacts'
ORDER BY p.id LIMIT 1001
