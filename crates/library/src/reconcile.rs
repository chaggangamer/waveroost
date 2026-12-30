//! Missing/moved-file reconciliation (FR-L11 / ER-3; ARCHITECTURE.md §4
//! "move/duplicate semantics"). Order matters and makes the whole pass
//! delete-free:
//!
//!   1. After parsing, BEFORE ingesting: load the rows already known under
//!      the root. Missing = known paths not seen this scan. Appeared =
//!      parsed files whose path is not yet known.
//!   2. Match missing×appeared on the reviewed evidence tuple — ALL of
//!      (size, duration, title, artist) — counting an evidence key with
//!      more than one candidate as ambiguous (skipped, never guessed).
//!   3. In one transaction: re-point each matched missing row's `path` to
//!      the new location (id — and with it track_stats/annotations/
//!      play_events — survives untouched), then flag still-missing rows
//!      with `missing_since = COALESCE(missing_since, now)` (FR-L11 flag,
//!      never destructive removal).
//!   4. The caller's normal upsert then lands the appeared file's fresh
//!      metadata ON the re-pointed row via the regular path-conflict path
//!      (which also clears `missing_since`).
//!
//! "Grace window" is not defined by the spec; matching only vanished×
//! appeared within ONE scan run is the narrowest non-inventive reading —
//! recorded as DECISIONS #17.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use rusqlite::Connection;

use crate::ingest::NormalizedTrack;

/// Reconciliation outcome counters (folded into the scan report).
#[derive(Debug, Default, Clone, Copy)]
pub struct ReconcileCounts {
    pub missing_flagged: u64,
    pub relinked: u64,
    pub ambiguous: u64,
}

/// The reviewed move-evidence tuple: ALL of (size, duration, title, artist).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct MoveEvidence {
    size: i64,
    /// Millisecond-quantized duration keeps float equality stable.
    duration_key: Option<i64>,
    title: String,
    artist: String,
}

fn evidence_of(track: &NormalizedTrack) -> MoveEvidence {
    MoveEvidence {
        size: track.size,
        duration_key: track.duration_sec.map(|d| (d * 1000.0).round() as i64),
        title: track.title.clone(),
        artist: track.main_artists.join("; "),
    }
}

/// Escape `%` and `_` for a LIKE prefix match (ESCAPE '\').
fn like_escape(text: &str) -> String {
    text.replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_")
}

/// Reconcile one scanned root. `seen` = every enumerated file path under
/// the root; `batch` = the parsed-and-normalized tracks about to be
/// upserted. Runs in ONE `BEGIN IMMEDIATE` transaction (same commit/
/// rollback pattern as `upsert_tracks`) and must be called BEFORE
/// `upsert_tracks` — the re-pointed paths let the upsert refresh the
/// original rows instead of inserting duplicates.
pub fn reconcile_root(
    conn: &Connection,
    root: &Path,
    seen: &[std::path::PathBuf],
    batch: &[NormalizedTrack],
    now: i64,
) -> Result<ReconcileCounts, rusqlite::Error> {
    conn.execute_batch("BEGIN IMMEDIATE")?;
    let outcome = (|| -> Result<ReconcileCounts, rusqlite::Error> {
        let mut counts = ReconcileCounts::default();
        let root_text = root.to_string_lossy();
        // Scope boundary: the LIKE prefix must
        // end at a separator — a bare prefix would match SIBLING roots
        // (`C:\Music` matching `C:\Music2\...`), falsely flagging rows the
        // scan never covered and enabling cross-scope row theft on relink.
        let rooted = root_text.trim_end_matches(['\\', '/']);
        let root_prefix = format!(
            "{}{}%",
            like_escape(rooted),
            like_escape(std::path::MAIN_SEPARATOR_STR)
        );
        let seen_lc: HashSet<String> = seen
            .iter()
            .map(|p| p.to_string_lossy().to_lowercase())
            .collect();

        // Known rows under the root with their stored evidence. The OLD
        // row's (size, duration, title, artist) IS the reviewed evidence —
        // a moved file keeps its content, so the metadata recorded at last
        // scan still describes it; the appeared file must equal it exactly.
        // Artist evidence = MAIN credits only, in ord — exactly what the
        // batch side builds (`main_artists.join("; ")`); including featured
        // credits here would make every `feat.` track unmatchable (see the
        // review finding 4).
        let mut stmt = conn.prepare(
            "SELECT t.id, t.path, t.size, t.duration_sec, t.title,
                    COALESCE((SELECT GROUP_CONCAT(ar.name, '; ' ORDER BY ta.ord)
                              FROM track_artists ta
                              JOIN artists ar ON ar.id = ta.artist_id
                              WHERE ta.track_id = t.id AND ta.role = 'main'), '')
             FROM tracks t
             WHERE t.path LIKE ?1 ESCAPE '\\'
             ORDER BY t.id",
        )?;
        let known: Vec<(i64, String, MoveEvidence)> = stmt
            .query_map(rusqlite::params![root_prefix], |row| {
                let size: i64 = row.get(2)?;
                let duration_sec: Option<f64> = row.get(3)?;
                let title: String = row.get(4)?;
                let artist: String = row.get(5)?;
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, String>(1)?,
                    MoveEvidence {
                        size,
                        duration_key: duration_sec.map(|d| (d * 1000.0).round() as i64),
                        title,
                        artist,
                    },
                ))
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        drop(stmt);
        let known_lc: HashMap<String, i64> = known
            .iter()
            .map(|(id, p, _)| (p.to_lowercase(), *id))
            .collect();

        // Appeared (parsed but not yet in the DB under the root).
        let appeared: Vec<&NormalizedTrack> = batch
            .iter()
            .filter(|t| !known_lc.contains_key(&t.path.to_lowercase()))
            .collect();

        // Missing rows (known paths not seen this scan).
        let missing: Vec<(i64, String, MoveEvidence)> = known
            .iter()
            .filter(|(_, path, _)| !seen_lc.contains(&path.to_lowercase()))
            .cloned()
            .collect();

        // Exact-evidence matching on BOTH sides: a missing row relinks to
        // an appeared file only when their evidence tuples are EQUAL and
        // unique on each side (no two missing rows share the evidence, no
        // two appeared files share it). Anything else counts ambiguous and
        // is left flagged — never merged on similarity.
        let mut appeared_by_ev: HashMap<MoveEvidence, Vec<&NormalizedTrack>> = HashMap::new();
        for track in &appeared {
            let ev = evidence_of(track);
            appeared_by_ev.entry(ev).or_default().push(track);
        }
        let mut missing_by_ev: HashMap<&MoveEvidence, Vec<(i64, String)>> = HashMap::new();
        for (id, path, ev) in &missing {
            missing_by_ev
                .entry(ev)
                .or_default()
                .push((*id, path.clone()));
        }
        let mut missing_ids_relinked: HashSet<i64> = HashSet::new();
        for (ev, new_rows) in &appeared_by_ev {
            if new_rows.len() != 1 {
                counts.ambiguous += new_rows.len() as u64;
                continue;
            }
            let Some(old_rows) = missing_by_ev.get(ev) else {
                continue; // genuinely new file — no match, upsert inserts it
            };
            if old_rows.len() != 1 {
                counts.ambiguous += old_rows.len() as u64;
                continue;
            }
            let (missing_id, new_path) = (old_rows[0].0, new_rows[0].path.clone());
            conn.execute(
                "UPDATE tracks SET path = ?1 WHERE id = ?2",
                rusqlite::params![new_path, missing_id],
            )?;
            missing_ids_relinked.insert(missing_id);
            counts.relinked += 1;
        }

        // Restore invariant: a row whose file
        // is seen again IS present — clear any stale flag. The scan's
        // unchanged-skip means the upsert never touches such rows, so
        // reconcile owns this half of the "NULL = present" invariant (the
        // unplug-drive → replug scenario otherwise flags forever).
        for (id, path, _) in &known {
            if seen_lc.contains(&path.to_lowercase()) {
                conn.execute(
                    "UPDATE tracks SET missing_since = NULL
                     WHERE id = ?1 AND missing_since IS NOT NULL",
                    rusqlite::params![id],
                )?;
            }
        }

        // Flag what is still missing after re-linking (FR-L11: flag, never
        // remove). Keep the EARLIEST timestamp for rows already flagged.
        for (id, _, _) in &missing {
            if missing_ids_relinked.contains(id) {
                continue;
            }
            conn.execute(
                "UPDATE tracks SET missing_since = COALESCE(missing_since, ?1)
                 WHERE id = ?2",
                rusqlite::params![now, id],
            )?;
            counts.missing_flagged += 1;
        }

        Ok(counts)
    })();
    match outcome {
        Ok(c) => {
            conn.execute_batch("COMMIT")?;
            Ok(c)
        }
        Err(e) => {
            let _ = conn.execute_batch("ROLLBACK");
            Err(e)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tags::TagData;

    /// Platform twin of the historical `C:\M` fixture root: byte-identical
    /// on Windows (behavior unchanged), a POSIX twin on Linux so the same
    /// assertions exercise the same separator semantics through the
    /// production code's `MAIN_SEPARATOR`-based scoping.
    fn fixture_root() -> &'static str {
        if cfg!(windows) {
            r"C:\M"
        } else {
            "/tmp/op-reconcile-fixture"
        }
    }

    /// Full fixture path as an owned String (`C:\M\a.mp3` on Windows,
    /// `/tmp/op-reconcile-fixture/a.mp3` on Linux).
    fn fixture(name: &str) -> String {
        std::path::Path::new(fixture_root())
            .join(name)
            .to_string_lossy()
            .into_owned()
    }

    /// Sibling root twin (`C:\M2` on Windows) for the sibling-scope test.
    fn fixture_sibling(name: &str) -> String {
        let root = if cfg!(windows) {
            r"C:\M2"
        } else {
            "/tmp/op-reconcile-fixture2"
        };
        std::path::Path::new(root)
            .join(name)
            .to_string_lossy()
            .into_owned()
    }

    fn db() -> Connection {
        let conn = Connection::open_in_memory().expect("db");
        conn.pragma_update(None, "foreign_keys", "ON").unwrap();
        op_db::migrate(&conn, None).expect("migrations");
        conn
    }

    fn track(path: &str, title: &str, artist: &str, album: &str) -> NormalizedTrack {
        crate::ingest::normalize(
            path,
            TagData {
                title: Some(title.to_string()),
                artist: Some(artist.to_string()),
                album: Some(album.to_string()),
                ..Default::default()
            },
            100,
            1234,
        )
    }

    fn evidence_of_row(conn: &Connection, path: &str) -> Option<(i64, Option<i64>)> {
        conn.query_row(
            "SELECT missing_since, size FROM tracks WHERE path = ?1 COLLATE NOCASE",
            rusqlite::params![path],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .ok()
    }

    #[test]
    fn rename_within_root_relinks_and_preserves_the_row() {
        let conn = db();
        let original = track(&fixture("a.mp3"), "Fjord", "Aurora Nord", "Nordlys");
        upsert_all(&conn, &[original]);
        let old_id: i64 = conn
            .query_row("SELECT id FROM tracks", [], |r| r.get(0))
            .unwrap();

        // Rescan where the file now appears under a new name: the seen set
        // lacks the old path and the batch carries the new one with EQUAL
        // evidence (same size/title/artist; duration None→None equal).
        let moved = track(&fixture("renamed.mp3"), "Fjord", "Aurora Nord", "Nordlys");
        let counts = reconcile_root(
            &conn,
            Path::new(fixture_root()),
            &[std::path::PathBuf::from(&fixture("renamed.mp3"))],
            &[moved],
            1000,
        )
        .unwrap();
        assert_eq!(counts.relinked, 1);
        assert_eq!(counts.missing_flagged, 0);

        // Same id, new path, no missing flag.
        let (id, path, missing_since): (i64, String, Option<i64>) = conn
            .query_row("SELECT id, path, missing_since FROM tracks", [], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })
            .unwrap();
        assert_eq!(id, old_id, "row identity survives the move");
        assert_eq!(path, fixture("renamed.mp3"));
        assert_eq!(missing_since, None);
    }

    #[test]
    fn rename_uses_credit_order_even_when_artist_ids_are_out_of_order() {
        let conn = db();
        let ordered_credit = "Second Artist; First Artist";
        upsert_all(
            &conn,
            &[
                track(&fixture("other.mp3"), "Other", "First Artist", "Other"),
                track(&fixture("original.mp3"), "Song", ordered_credit, "Album"),
            ],
        );
        let other = std::path::PathBuf::from(fixture("other.mp3"));
        let renamed = fixture("renamed.mp3");
        let counts = reconcile_root(
            &conn,
            Path::new(fixture_root()),
            &[other, std::path::PathBuf::from(&renamed)],
            &[track(&renamed, "Song", ordered_credit, "Album")],
            1000,
        )
        .unwrap();

        assert_eq!(counts.relinked, 1);
        assert_eq!(counts.missing_flagged, 0);
    }

    #[test]
    fn deletion_is_flagged_never_removed_and_stays_flagged() {
        let conn = db();
        upsert_all(
            &conn,
            &[
                track(&fixture("keep.mp3"), "Keep", "A", "AL"),
                track(&fixture("gone.mp3"), "Gone", "B", "BL"),
            ],
        );
        let gone_id: i64 = conn
            .query_row("SELECT id FROM tracks WHERE title='Gone'", [], |r| r.get(0))
            .unwrap();

        // Rescan: keep.mp3 still seen; gone.mp3 vanished, nothing appeared.
        let counts = reconcile_root(
            &conn,
            Path::new(fixture_root()),
            &[std::path::PathBuf::from(&fixture("keep.mp3"))],
            &[],
            1000,
        )
        .unwrap();
        assert_eq!(counts.missing_flagged, 1);

        // Flagged, not deleted; row + identity intact (ER-3 surfaces at
        // play time).
        let (n, flag): (i64, Option<i64>) = conn
            .query_row(
                "SELECT COUNT(*), (SELECT missing_since FROM tracks WHERE id=?1) FROM tracks",
                rusqlite::params![gone_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(n, 2, "flagged rows are never removed");
        assert_eq!(flag, Some(1000));

        // Repeat: flag keeps its ORIGINAL timestamp (idempotent).
        reconcile_root(
            &conn,
            Path::new(fixture_root()),
            &[std::path::PathBuf::from(&fixture("keep.mp3"))],
            &[],
            2000,
        )
        .unwrap();
        let flag2: Option<i64> = conn
            .query_row(
                "SELECT missing_since FROM tracks WHERE id = ?1",
                rusqlite::params![gone_id],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(flag2, Some(1000), "earliest flag timestamp is kept");
    }

    #[test]
    fn restored_file_clears_the_flag_via_upsert() {
        let conn = db();
        upsert_all(&conn, &[track(&fixture("x.mp3"), "X", "A", "AL")]);
        reconcile_root(&conn, Path::new(fixture_root()), &[], &[], 1000).unwrap();
        let flagged: Option<i64> = conn
            .query_row("SELECT missing_since FROM tracks", [], |r| r.get(0))
            .unwrap();
        assert_eq!(flagged, Some(1000));

        // The file is back: the normal upsert (same path, new mtime) must
        // clear the flag — restore semantics.
        let mut restored = track(&fixture("x.mp3"), "X", "A", "AL");
        restored.mtime = 999;
        crate::ingest::upsert_tracks(&conn, &[restored], 1000).unwrap();
        let cleared: Option<i64> = conn
            .query_row("SELECT missing_since FROM tracks", [], |r| r.get(0))
            .unwrap();
        assert_eq!(cleared, None, "restore clears the FR-L11 flag");
    }

    #[test]
    fn identical_evidence_on_two_files_is_ambiguous_and_never_merged() {
        let conn = db();
        // Two DIFFERENT real files, byte-identical metadata (the corpus's
        // copied-tone case): one disappears, one fresh copy appears.
        upsert_all(&conn, &[track(&fixture("orig.mp3"), "Tone", "A", "AL")]);
        let mut copy_a = track(&fixture("copy_a.mp3"), "Tone", "A", "AL");
        let mut copy_b = track(&fixture("copy_b.mp3"), "Tone", "A", "AL");
        copy_a.size = 1234;
        copy_b.size = 1234;
        copy_a.duration_sec = Some(2.0);
        copy_b.duration_sec = Some(2.0);

        // Both appeared in the same scan; the old row went missing.
        let counts = reconcile_root(
            &conn,
            Path::new(fixture_root()),
            &[
                std::path::PathBuf::from(&fixture("copy_a.mp3")),
                std::path::PathBuf::from(&fixture("copy_b.mp3")),
            ],
            &[copy_a.clone(), copy_b.clone()],
            1000,
        )
        .unwrap();

        // Ambiguous: the missing row must NOT be silently merged onto
        // either copy. Now the normal upsert lands both copies as their
        // own rows (exactly what the scan does after reconcile).
        assert!(counts.ambiguous >= 1);
        assert_eq!(counts.relinked, 0);
        upsert_all(&conn, &[copy_a, copy_b]);
        let (rows, flagged): (i64, i64) = conn
            .query_row(
                "SELECT COUNT(*), COUNT(missing_since) FROM tracks",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(rows, 3, "nothing was merged away");
        assert_eq!(flagged, 1, "the vanished original stays flagged");
    }

    #[test]
    fn different_metadata_never_matches() {
        let conn = db();
        upsert_all(&conn, &[track(&fixture("old.mp3"), "Old Song", "A", "AL")]);
        // A completely different file appears; size+title+artist differ.
        let mut other = track(&fixture("new.mp3"), "Other Song", "B", "BL");
        other.size = 999999;
        let counts = reconcile_root(
            &conn,
            Path::new(fixture_root()),
            &[std::path::PathBuf::from(&fixture("new.mp3"))],
            &[other.clone()],
            1000,
        )
        .unwrap();
        assert_eq!(counts.relinked, 0, "no evidence equality — no relink");
        assert_eq!(counts.missing_flagged, 1, "old row flagged");
        upsert_all(&conn, &[other]);
        let (a_path, b_path): (String, String) = conn
            .query_row(
                "SELECT (SELECT path FROM tracks WHERE title='Old Song'),
                        (SELECT path FROM tracks WHERE title='Other Song')",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(a_path, fixture("old.mp3"));
        assert_eq!(b_path, fixture("new.mp3"));
    }

    #[test]
    fn unchanged_and_new_files_are_untouched() {
        let conn = db();
        upsert_all(&conn, &[track(&fixture("stay.mp3"), "Stay", "A", "AL")]);
        let fresh = track(&fixture("fresh.mp3"), "Fresh", "B", "BL");
        let counts = reconcile_root(
            &conn,
            Path::new(fixture_root()),
            &[
                std::path::PathBuf::from(&fixture("stay.mp3")),
                std::path::PathBuf::from(&fixture("fresh.mp3")),
            ],
            &[fresh],
            1000,
        )
        .unwrap();
        assert_eq!(counts.relinked, 0);
        assert_eq!(counts.missing_flagged, 0);
        assert_eq!(counts.ambiguous, 0);
        let flags: i64 = conn
            .query_row("SELECT COUNT(missing_since) FROM tracks", [], |r| r.get(0))
            .unwrap();
        assert_eq!(flags, 0);
    }

    /// Helper: upsert without reconcile (tests call reconcile explicitly).
    fn upsert_all(conn: &Connection, batch: &[NormalizedTrack]) {
        crate::ingest::upsert_tracks(conn, batch, 1000).expect("upsert");
    }

    #[test]
    fn sibling_roots_never_leak_into_each_others_scope() {
        // `C:\M` and `C:\M2` are legal sibling
        // roots (paths_overlap is component-wise). The LIKE prefix must end
        // at a separator or scanning `C:\M` flags `C:\M2` rows missing and
        // can hijack them on relink.
        let conn = db();
        let mut sib = track(&fixture_sibling("sib.mp3"), "Sibling Song", "B", "BL");
        sib.size = 4321;
        upsert_all(
            &conn,
            &[track(&fixture("mine.mp3"), "Mine", "A", "AL"), sib],
        );

        // Scanning C:\M only: the sibling row is out of scope — never
        // flagged, never a relink candidate.
        let counts = reconcile_root(
            &conn,
            Path::new(fixture_root()),
            &[std::path::PathBuf::from(&fixture("mine.mp3"))],
            &[],
            1000,
        )
        .unwrap();
        assert_eq!(
            counts.missing_flagged, 0,
            "sibling row must stay out of scope"
        );
        assert_eq!(counts.relinked, 0);
        let sib_flag: Option<i64> = conn
            .query_row(
                &format!(
                    "SELECT missing_since FROM tracks WHERE path = '{}'",
                    fixture_sibling("sib.mp3")
                ),
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(sib_flag, None, "sibling-root row never flagged");
    }

    #[test]
    fn seen_but_unchanged_rows_have_stale_flags_cleared() {
        // The drive-unplug scenario. The upsert
        // never touches unchanged files, so reconcile owns the restore half
        // of the invariant: a flagged row whose file is seen again is
        // cleared even when mtime+size are identical.
        let conn = db();
        upsert_all(&conn, &[track(&fixture("x.mp3"), "X", "A", "AL")]);
        reconcile_root(&conn, Path::new(fixture_root()), &[], &[], 1000).unwrap();
        let flagged: Option<i64> = conn
            .query_row("SELECT missing_since FROM tracks", [], |r| r.get(0))
            .unwrap();
        assert_eq!(flagged, Some(1000));
        // File returns UNCHANGED (same mtime/size — no upsert will run):
        // reconcile with the path seen must clear the flag.
        reconcile_root(
            &conn,
            Path::new(fixture_root()),
            &[std::path::PathBuf::from(&fixture("x.mp3"))],
            &[],
            2000,
        )
        .unwrap();
        let cleared: Option<i64> = conn
            .query_row("SELECT missing_since FROM tracks", [], |r| r.get(0))
            .unwrap();
        assert_eq!(cleared, None, "seen rows must never stay flagged");
    }

    #[test]
    fn featured_credits_still_match_on_move() {
        // evidence is MAIN-credits-only on BOTH
        // sides — a `feat.` track must relink, not duplicate+flag.
        let conn = db();
        let t = crate::ingest::normalize(
            &fixture("feat.mp3"),
            TagData {
                title: Some("Many Hands".into()),
                artist: Some("Aurora Nord feat. Choir".into()),
                album: Some("Collabs".into()),
                ..Default::default()
            },
            100,
            555,
        );
        upsert_all(&conn, &[t]);
        let old_id: i64 = conn
            .query_row("SELECT id FROM tracks", [], |r| r.get(0))
            .unwrap();
        let moved = crate::ingest::normalize(
            &fixture("feat-moved.mp3"),
            TagData {
                title: Some("Many Hands".into()),
                artist: Some("Aurora Nord feat. Choir".into()),
                album: Some("Collabs".into()),
                ..Default::default()
            },
            101,
            555,
        );
        let counts = reconcile_root(
            &conn,
            Path::new(fixture_root()),
            &[std::path::PathBuf::from(&fixture("feat-moved.mp3"))],
            &[moved],
            1000,
        )
        .unwrap();
        assert_eq!(counts.relinked, 1, "feat. track relinks on rename");
        let (id, path): (i64, String) = conn
            .query_row(
                "SELECT id, path FROM tracks WHERE title = 'Many Hands'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(id, old_id, "row identity preserved");
        assert!(path.ends_with("feat-moved.mp3"));
    }
}
