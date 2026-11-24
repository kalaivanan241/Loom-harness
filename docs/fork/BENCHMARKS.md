# Benchmarks

`crates/loom_tests/benches/perf.rs` measures the API end to end: an HTTP
request through the router, session auth, permission checks as a
**non-admin** user, the document controller and Postgres, the way the desk
calls it.

```sh
TEST_DATABASE_URL=postgres://postgres:postgres@127.0.0.1:55432/postgres \
  cargo bench -p loom_tests --bench perf
```

It creates a throwaway database, seeds 100,000 rows into a DocType with
five fields (one Select marked `in_standard_filter`, one Currency, one
Date), and a parent DocType whose documents have 500 child rows.

## Results

Machine: 2 vCPUs (AMD EPYC 9354P), 8 GB RAM, Postgres 16 in Docker on the
same host, release build. Times are per request, in milliseconds; each
operation is warmed up once.

| Operation | Before median | After median | After p95 |
|---|---:|---:|---:|
| List, first page (20 rows, newest first) | 19.4 | **1.1** | 1.9 |
| List, filter (status, amount) + sort by amount | 26.3 | 25.9 | 37.9 |
| List, search on customer | 19.3 | **1.1** | 3.7 |
| List, deep page (offset 50,000) | 55.1 | **7.7** | 12.1 |
| List, one 500-row page | 30.8 | **12.0** | 16.4 |
| Count grouped by status (100k rows) | 75.3 | **28.0** | 31.7 |
| Sum of amount, this year (100k rows) | 40.7 | 40.0 | 55.6 |
| Create a document with 500 child rows | 158.1 | **40.5** | 58.7 |
| Read a document with 500 child rows | 13.1 | 13.2 | 16.8 |
| Save it back with 1 of 500 rows changed | 187.3 | **66.6** | 74.8 |

## What changed

The first run showed three problems, fixed in the same commit as the
benchmark:

1. **No index for the default sort.** Lists sort by `modified DESC` by
   default, and nothing indexed it, so every first page sorted the whole
   table. Every DocType table now gets an index on `modified`.
2. **Child rows were read with a full scan.** Child tables had no index on
   `parent`, so reading one document's rows scanned every row of every
   document (invisible with few documents, linear in table size). Child
   tables now get an index on `(parent, parentfield, idx)`. Existing sites
   get both indexes at the next migrate.
3. **One `INSERT` per child row.** Saving a document wrote its child rows
   one statement at a time (500 round trips). They are now written with
   multi-row `INSERT`s (chunked under Postgres's bind-parameter limit;
   a missing key still gets the column default).

Grouped aggregates (dashboard charts) now group on the column and convert
only the groups to JSON, instead of hashing a JSON value per row.

## Notes

- **Filter + sort on a non-indexed field** (`amount`) scans the matching
  rows: about 26 ms at 100k rows. Fields people filter on should be marked
  *in standard filter*, which also indexes them; an index for a custom sort
  order is a site-specific decision.
- **Sums and counts** scan the rows that match their filters (about 30–40
  ms per 100k). That is fine for dashboards; much larger tables would want
  a cached or incremental aggregate.
- **Saving a document replaces all its child rows** (delete, then insert).
  With batching that costs ~65 ms for 500 rows; diffing rows would make
  single-row edits cheaper but is not needed at this size.
- **Deep pages** use `OFFSET`, which still walks the skipped rows through
  the index (8 ms at 50,000). The desk pages through lists with virtual
  scrolling in 20–500 row pages, so very deep offsets are rare.

## Plugins (P4)

`crates/loom_tests/benches/plugins.rs` measures plugins the same way:
through the router, session auth and permission checks as a non-admin
user.

```sh
TEST_DATABASE_URL=postgres://postgres:postgres@127.0.0.1:55432/postgres \
  cargo bench -p loom_tests --bench plugins
```

Same machine as above (2 vCPUs, Postgres 16 in Docker on the same host,
release build). On two cores, runs vary by about a quarter. The
throughput figures are each the median of three trials of 2,000
requests.

### Start

| Operation | Median ms | p95 ms |
|---|---:|---:|
| Enable a plugin: load its module and run `setup` in a new runtime | 4.5 | 7.7 |
| Cold start: enable it, then its first request answered | 4.8 | 8.0 |
| Warm: a request to a running plugin's route (no database) | 0.13 | 0.9 |
| Read a document through the core API | 0.84 | 2.3 |
| The same read through a plugin route (`ctx.docs.get`) | 1.4 | 3.4 |

Across runs, cold start was 3–9 ms. A plugin route that doesn't touch
the database answers in about a tenth of a millisecond. That's the cost
of the sandbox: a pooled QuickJS runtime, passing the request in and the
answer out.

### Hook overhead on a save

Inserting a small document:

| With | Median ms | p95 ms |
|---|---:|---:|
| No plugin hooks | 3.9 | 8.0 |
| A `before_save` hook that does nothing | 3.8 | 8.6 |
| A `before_save` hook that changes a field | 3.9 | 8.1 |

A plugin hook costs less than the run-to-run noise of a save: well under
a millisecond, against a save that's mostly Postgres. Across runs, the
hook that changes a field added 0–0.7 ms.

### Route throughput

Requests per second:

| Concurrency | Plugin route, no database | Plugin route reading a document | Core API read |
|---:|---:|---:|---:|
| 1 | 6,467 | 636 | 605 |
| 4 | 23,122 | 1,415 | 1,863 |
| 16 | 22,325 | 1,455 | 2,551 |
| 32 | 35,710 | 1,505 | 2,280 |

- **Reads level off at four in flight.** A plugin has 4 interactive
  runtimes by default (`PoolConfig`), so reads through a plugin stop
  growing at about 1,450 a second. Further requests wait (up to 64, for
  5 s) rather than add load. That's the point of the per-plugin limit: one
  busy plugin can't take over the server.
- **The core API keeps scaling** with the database connections.
- **The plugin route that doesn't touch the database** scales with CPU.

### What changed

**Every `ctx.docs` and `ctx.kv` call outside a document's transaction ran
in a transaction of its own:** BEGIN, the query, COMMIT, which is two
extra round trips per call. Reads (`get`, `list`, `search`, `count`,
`exists`, and `kv.get`/`kv.list`) now use a pooled connection directly,
as the core API does. Writes still get their own transaction, and inside
a document's transaction everything joins it.

| | Before | After |
|---|---:|---:|
| Read through a plugin route, median | 2.02 ms (1.9× the core read) | 1.42 ms (1.7×) |
| Reads through a plugin route, 4 in flight | 1,129/s | 1,415/s |

What's left of the difference is the route invocation itself, a second
permission check (the plugin's grant as well as the person's), and passing
the document from Rust into JavaScript and back as JSON.
