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
