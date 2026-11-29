# Monitoring

`/metrics` on the metrics port (`METRICS_ADDR`, default `0.0.0.0:9464`) is
Prometheus text: bytes up and down, uploads and downloads by state, the upload
queue, distinct users served, searches received, answered and shed under
load, distributed-network position, shared files, folders and bytes, jobs by
status, job outcomes by cause (`slsk_job_outcomes_total`), unread messages and
open wishes. Everything is a counter or a gauge with a small, fixed label set,
and every name starts `slsk_`, for the protocol.

The engine's counters start from zero with each process. What should outlast a
deploy is kept in the database and read at scrape time: lifetime bytes up and
down and uploads by outcome (`slsk_lifetime_*`), and distinct users served in
the last day, week and ever (`slsk_served_users`).

The Pulumi component annotates the pod for scraping (`prometheus.io/scrape`,
`prometheus.io/port`, `prometheus.io/path`). Why albums did not import cleanly
is also on the Triage page and in the `triage` query, with examples and the
version that produced each.
