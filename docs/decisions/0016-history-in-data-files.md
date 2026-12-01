# 0016 — History in plain data files, not SQLite

Status: Accepted · 2026-11-12 · Replaces the SQLite store in architecture §7 · Summaries computed from raw once an hour (amended the same day)

**Context.** Phase 4 adds history: values kept on the host, so the machine page can show the past hour, day, week or year. Architecture §7 planned this as SQLite (`rusqlite`, bundled). Looking again at what history actually has to do:

- add values as they arrive, one machine at a time;
- read one machine's values over a time range;
- drop values older than the retention setting;
- delete one machine's history, or all of it;

and at what you asked for: files that are easy to back up and to move.

None of that needs a query engine. It needs files you can append to, read in order and delete.

**Decision.** Each host keeps history as plain files in its data folder, one folder per machine and one file per period:

```
<data>/history/<machine-id>/machine.json        name, OS, hardware; rewritten when they change
<data>/history/<machine-id>/raw/2026-11-12.mmh  every value as it arrives
<data>/history/<machine-id>/minute/2026-11-12.mmh
<data>/history/<machine-id>/hour/2026-11.mmh
```

| Tier | One file per | Each value | Kept by default |
| --- | --- | --- | --- |
| raw | day (UTC) | time, value | 2 days |
| minute | day (UTC) | time, average, low, high, count | 14 days |
| hour | month (UTC) | time, average, low, high, count | 1 year |

**The file format** (`.mmh`, version 1, little-endian, the same on every OS):

- **Header**, 16 bytes: `MMH1`, the tier (one byte), three reserved bytes, the period's start time (`i64`, Unix milliseconds).
- **Records**, each starting with a type byte:
  - `1` **series:** a series number (`u16`) and its key (`u16` length, then UTF-8), such as `cpu.usage` or `cpu.usage{"core":"3"}`: the metric, then its labels as JSON, so any label text (a disk named `My, Drive`) is safe. Written the first time a series appears in the file, so every file stands on its own.
  - `2` **description:** a metric's description (`u16` length, then the API's `MetricDesc` JSON: title, unit, levels). Written once per metric per file, so a file can be charted without its host.
  - `3` **value:** series number (`u16`), time since the period's start (`u32` ms; a month fits), value (`f32`): 11 bytes. Minute and hour values add low and high (`f32`) and the count (`u16`): 21 bytes.
- **Only numbers are stored.** States and text (`info`, `state` metrics) stay in the hub's latest values, as §7 already said.
- `f32` keeps 7 significant digits: more than any chart shows. It halves the disk use of `f64`.

**Writing.** One writer task owns the files.

- **Raw values are what arrived.** Agents send a value when it moves noticeably, and every value at least once a minute (ADR 0004), so a steady value has one raw value a minute and a moving one more. Minute and hour summaries average the values that arrived.
- **It writes only raw values.** It buffers them and appends every 5 seconds. It doesn't `fsync`: a power cut loses at most the last few seconds.
- A file is only ever appended to. If a crash leaves half a record at the end, the reader stops at the last whole one. The writer trims that half record before appending again.

**Summaries: computed from the raw files, once an hour** (decided 2026-11-12).

- A few minutes past each hour, the writer reads the hour just finished back from each machine's raw file. It works out a minute value for every minute and one hour value per series, then appends them to the minute and hour files.
- **The raw files are the only record:** summaries can always be worked out again from them, while raw is kept.
- **Nothing is held in memory between runs,** so a restart loses nothing. On start, the writer catches up any finished hour that isn't summarised yet. It knows where it got to from the newest value in the minute files, so an hour is never summarised twice.
- It reads about 1 MB an hour for your fleet, mostly still cached by the OS.
- **The newest hour isn't summarised yet,** which doesn't matter: anything under 6 hours is drawn from raw values.
- **Computing summaries only when asked** was considered and rejected: it means keeping raw values forever (about 7 GB a year for your fleet), and a year's chart would read all of them every time.

**Reading.** The series endpoint picks a tier from the range asked for (raw up to 6 hours, minute up to 3 days, hour beyond). It opens the files that overlap the range, one at a time and in order (a day's file for one machine is a few MB), reads straight through and keeps the matching series. The newest part, not summarised yet, is summarised from raw values as it's read.

**Retention and delete.**

- **Retention:** once a day, delete the files whose period ended before the cut-off.
- **Delete one machine:** delete its folder. **Delete everything:** delete `history`.
- The space comes back immediately (SQLite keeps the file size until `VACUUM`).
- The Settings screen shows the folder's size.

*Amended 2026-11-16, as built:*

- **One setting, "Keep history for"** (Settings → History on a host, or `history_days` in the config; 1 year by default, up to 10 years). It sets how long hour values are kept. Raw values stay at 2 days and minute values at 14. A choice shorter than that cuts those tiers too. Per-tier settings were left out: one number is easier to understand, and hour values are where the years go.
- **Retention runs every 5 minutes** with the summaries, not once a day. A shorter setting takes effect straight away.
- **Settings lists each machine's history:** its size on disk, when its oldest value is from, and a Delete button. Retired machines are listed too, by the name in their `machine.json`.
- **Delete goes through the history writer,** which first closes the machine's open raw file. Windows can't delete an open file. If the machine still reports, new history starts from then. To stop it reporting, revoke its pairing.
- **Local only:** `GET`/`PUT /api/v1/history` and `DELETE /api/v1/history/{id}` aren't served over remote access or relayed to agents, like the other settings.

**Backup and moving.**

- Copy `history`, or one machine's folder, at any time, even while `mm-core` is running.
- Past periods' files never change. Today's file may end in half a record if copied mid-write, and the reader ignores it.
- Copy the folder to another host's data folder and its history appears there.

**Sizing for your setup.** Same assumptions as §7: 6 machines × about 100 series, mostly idle at 30 s.

| Tier | Per day | Kept | Disk |
| --- | --- | --- | --- |
| raw | ≈ 1.7 M values × 11 B ≈ 19 MB | 2 days | ≈ 40 MB |
| minute | ≈ 0.86 M × 21 B ≈ 18 MB | 14 days | ≈ 250 MB |
| hour | ≈ 14 k × 21 B ≈ 0.3 MB | 1 year | ≈ 110 MB |

That's about 400 MB, under half the SQLite estimate. Minute retention is still the main lever.

**Alternatives.**

- **SQLite (the §7 plan).** One file, flexible queries, crash safety built in. But it adds the engine to `mm-core` (about 1 MB of binary and its own page cache, against memory limits we're already close to on the Mac). Deleting doesn't return space without a `VACUUM`. Copying a live database needs its backup command, not a file copy. And history needs none of the flexibility.
- **An embedded time-series database** (a Rust crate). The right shape, but a large dependency for four operations.
- **CSV or JSON lines.** Readable in any editor, but 4–6 times the size, and slow to read back for a year's chart. CSV belongs in an export instead (below).

**Consequences.**

- **`store/` becomes a small module** (format, writer, summaries, reader, retention) of a few hundred lines, with tests for torn writes, summaries, retention and every tier. It's the only code that touches `history/`.
- **No C dependency** for the store. `ring`'s assembly is the only C-like code left.
- **Flexible questions** ("every machine above 80 % last Tuesday") move to export: the files are self-describing, so a later export command or viewer can turn them into CSV for a spreadsheet or another tool, without involving `mm-core`. See "Ideas for later phases" in the architecture doc.
- **The format is versioned** by its header. A later version must still read version 1 files, or convert them in place on first start.
