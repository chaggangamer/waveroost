// @vitest-environment node
/**
 * Persistence + shell contract tests (Package C, D5 and the prefs round).
 *
 * The Rust integration suites (crates/db/tests/survival_matrix.rs,
 * video_playlists_persistence.rs, video_play_events.rs) prove survival
 * through the real `Db::open`. Cargo is not part of this package's
 * harness, so this suite re-proves the same contract in Node against the
 * REAL migration SQL — imported raw from crates/db/src/lib.rs, i.e. the
 * exact bytes that ship — through the dependency-free `node:sqlite`:
 *
 * - one temp dir FIXED for the whole run (the stand-in for the app-data
 *   dir the shell resolves once per launch — prior live checks were
 *   invalid because every run got a fresh profile);
 * - (a) normal reopen: close the writer, reopen, rows survive;
 * - (b) unclean exit: the `db` + `-wal` + `-shm` set is copied WHILE the
 *   writer connection is still open (committed frames still sitting in
 *   the WAL), then the snapshot is reopened — the recovered database
 *   must see everything a crashed process had committed.
 *
 * It also locks the two shell contracts the frontend depends on:
 * - the app-data override WAVEROOST_APP_DATA_DIR is honored by debug
 *   builds ONLY (a stray env var can never redirect a release profile);
 * - set_setting's write allowlist is exactly the shell-managed key set
 *   (the volume/loop/speed/shuffle prefs among them) — any other key is
 *   rejected, so the prefs persistence path cannot be subverted or
 *   polluted from the webview.
 */

import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import { copyFileSync, existsSync, mkdirSync, mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import dbCrateSource from '../../crates/db/src/lib.rs?raw';
import shellSource from '../../src-tauri/src/lib.rs?raw';
// Node built-in typings live in ./node-runtime.d.ts (no @types/node here).

import { DatabaseSync } from 'node:sqlite';

type SqliteDatabase = InstanceType<typeof DatabaseSync>;

interface ParsedMigration {
  version: number;
  name: string;
  sql: string;
}

/** Extract the ordered migration list from the crate source. Anything the
 *  pattern cannot read fails the suite instead of silently skipping. */
function parseMigrations(source: string): ParsedMigration[] {
  const start = source.indexOf('pub const MIGRATIONS: &[Migration] = &[');
  const end = source.indexOf('\n];', start);
  if (start === -1 || end === -1) {
    throw new Error('MIGRATIONS block not found in crates/db/src/lib.rs');
  }
  const block = source.slice(start, end);
  const migrations: ParsedMigration[] = [];
  const entry = /version:\s*(\d+),\s*name:\s*"([^"]+)",\s*sql:\s*"([\s\S]*?)",\s*\}/g;
  for (const match of block.matchAll(entry)) {
    const version = Number(match[1]);
    const name = match[2];
    const sql = match[3];
    if (Number.isNaN(version) || name === undefined || sql === undefined) {
      throw new Error(`cannot read migration ${String(match[1])} from the crate source`);
    }
    migrations.push({ version, name, sql });
  }
  if (migrations.length === 0) throw new Error('no migrations parsed from the crate source');
  return migrations;
}

/** Mirror of Db::init's pragmas: WAL + foreign_keys + synchronous NORMAL —
 *  the durability posture the real app runs under. */
const PRAGMAS = 'PRAGMA journal_mode=WAL; PRAGMA foreign_keys=ON; PRAGMA synchronous=NORMAL;';

const BOOTSTRAP =
  'CREATE TABLE IF NOT EXISTS schema_migrations (' +
  'version INTEGER PRIMARY KEY, name TEXT NOT NULL, ' +
  'checksum TEXT NOT NULL, applied_at INTEGER NOT NULL);';

/** Open, set the pragmas, and apply every pending migration — mirroring
 *  `migrate`: each migration's SQL plus its schema_migrations row and the
 *  user_version bump inside one transaction. */
function openAndMigrate(path: string, migrations: ParsedMigration[]): SqliteDatabase {
  const db: SqliteDatabase = new DatabaseSync(path);
  db.exec(PRAGMAS);
  db.exec(BOOTSTRAP);
  const row = db.prepare('PRAGMA user_version').get() as { user_version: number } | undefined;
  const current = row?.user_version ?? 0;
  for (const migration of migrations) {
    if (migration.version <= current) continue;
    db.exec('BEGIN IMMEDIATE;');
    db.exec(migration.sql);
    db.prepare(
      'INSERT INTO schema_migrations (version, name, checksum, applied_at) VALUES (?, ?, ?, ?)',
    ).run(migration.version, migration.name, 'node-contract-test', 0);
    db.exec(`PRAGMA user_version = ${migration.version};`);
    db.exec('COMMIT;');
  }
  return db;
}

/** Seed one row of every D5 surface: a playlist with an entry, the
 *  persisted prefs keys, and a migration-0010 recently-played event. */
function seed(db: SqliteDatabase): void {
  db.exec("INSERT INTO tracks (id, path, title, date_added) VALUES (1, 'music/song-a.mp3', 'Song A', 1);");
  db.exec("INSERT INTO playlists (id, name, date_added) VALUES (1, 'Mix', 1);");
  db.exec('INSERT INTO playlist_tracks (playlist_id, track_id, position) VALUES (1, 1, 0);');
  db.exec(
    "INSERT INTO settings (key, value) VALUES ('volume', '0.5'), ('video.loop', '1')," +
      " ('video.speed', '1.25'), ('video.shuffle', '1');",
  );
  db.exec(
    "INSERT INTO links (id, url, video_id, title, date_added)" +
      " VALUES (1, 'https://www.youtube.com/watch?v=oAVhUAaVCVQ', 'oAVhUAaVCVQ', 'Video', 1);",
  );
  db.exec('INSERT INTO video_play_events (link_id, played_at) VALUES (1, 1700000000);');
}

interface Snapshots {
  playlists: unknown[];
  entries: unknown[];
  settings: unknown[];
  events: unknown[];
}

function readAll(db: SqliteDatabase): Snapshots {
  return {
    playlists: db.prepare('SELECT id, name FROM playlists ORDER BY id').all(),
    entries: db
      .prepare('SELECT playlist_id, track_id, position FROM playlist_tracks ORDER BY playlist_id, position')
      .all(),
    settings: db.prepare('SELECT key, value FROM settings ORDER BY key').all(),
    events: db.prepare('SELECT link_id, played_at FROM video_play_events ORDER BY id').all(),
  };
}

const EXPECTED: Snapshots = {
  playlists: [{ id: 1, name: 'Mix' }],
  entries: [{ playlist_id: 1, track_id: 1, position: 0 }],
  settings: [
    { key: 'video.loop', value: '1' },
    { key: 'video.shuffle', value: '1' },
    { key: 'video.speed', value: '1.25' },
    { key: 'volume', value: '0.5' },
  ],
  events: [{ link_id: 1, played_at: 1700000000 }],
};

const migrations = parseMigrations(dbCrateSource);

/** One temp dir for the WHOLE run — the persistence claims only mean
 *  anything when every scenario points at the same directory. */
let dataDir = '';

beforeAll(() => {
  dataDir = mkdtempSync(join(tmpdir(), 'waveroost-d5-'));
});

afterAll(() => {
  if (dataDir) rmSync(dataDir, { recursive: true, force: true });
});

describe('migration set (crates/db, shipped SQL)', () => {
  it('parses an ascending, non-empty set including 0012 removed_tracks', () => {
    const versions = migrations.map((m) => m.version);
    expect(versions).toContain(10);
    // 0011 (one playlist system, ADR-006) is the current tail.
    expect(versions).toContain(11);
    const sorted = [...versions].sort((a, b) => a - b);
    expect(versions).toEqual(sorted);
    // Contiguity: a migration silently dropped from the middle (an
    // unreferenced ALTER, say) must fail here, not just a missing tail.
    expect(versions).toEqual(Array.from({ length: versions.length }, (_, i) => i + 1));
    const last = migrations[migrations.length - 1];
    expect(last?.sql).toContain('CREATE TABLE removed_tracks');
    expect(last?.name).toBe('removed_tracks');
  });
});

describe('persistence with a fixed temp data dir (D5)', () => {
  it('survives a normal close-and-reopen', () => {
    expect(Boolean(dataDir), 'temp data dir did not resolve').toBe(true);
    const dbPath = join(dataDir, 'clean', 'library.db');
    mkdirSync(join(dataDir, 'clean'));

    const first = openAndMigrate(dbPath, migrations);
    seed(first);
    first.close(); // clean close — SQLite checkpoints the WAL on last close

    const reopened = openAndMigrate(dbPath, migrations);
    expect(readAll(reopened)).toEqual(EXPECTED);
    reopened.close();
  });

  it('survives an unclean exit with a dirty WAL', () => {
    expect(Boolean(dataDir), 'temp data dir did not resolve').toBe(true);
    const crashDb = join(dataDir, 'crash', 'library.db');
    mkdirSync(join(dataDir, 'crash'));
    const snapshotDb = join(dataDir, 'crash-snapshot', 'library.db');
    mkdirSync(join(dataDir, 'crash-snapshot'));

    const writer = openAndMigrate(crashDb, migrations);
    seed(writer);

    // The crash: copy db + -wal + -shm WHILE the writer is still open, so
    // the committed rows are still in the WAL sidecar, not checkpointed.
    // Scope: a process crash, not power loss — synchronous=NORMAL keeps
    // committed frames in the OS cache, so power-cut durability is out of
    // scope here (and unchanged from the app's real posture).
    for (const suffix of ['', '-wal', '-shm']) {
      const source = crashDb + suffix;
      if (existsSync(source)) copyFileSync(source, snapshotDb + suffix);
    }
    // The snapshot really is dirty: the WAL carries the committed frames.
    expect(existsSync(crashDb + '-wal')).toBe(true);
    writer.close(); // the process "dies" here; the snapshot is what remains

    const recovered = openAndMigrate(snapshotDb, migrations);
    expect(readAll(recovered)).toEqual(EXPECTED);
    recovered.close();
  });
});

describe('app data dir contract', () => {
  it('honors WAVEROOST_APP_DATA_DIR in debug builds only', () => {
    expect(shellSource).toContain('const SMOKE_APP_DATA_VAR: &str = "WAVEROOST_APP_DATA_DIR";');
    // The variable flows through smoke_override_from with the debug gate —
    // a release build receives `false` and ignores the env var entirely.
    expect(shellSource).toContain(
      'smoke_override_from(cfg!(debug_assertions), std::env::var_os(SMOKE_APP_DATA_VAR))',
    );
    expect(shellSource).toMatch(/fn smoke_override_from[\s\S]*?if !debug_build \{\s*return None;/);
  });
});

describe('set_setting write allowlist', () => {
  function parseAllowedKeys(source: string): string[] {
    // The array holds identifier constants (QUEUE_KEY, ...), not literals —
    // resolve each against the shell's own `const NAME: &str = "value";`
    // declarations so the test reads the same values the shell writes.
    const start = source.indexOf('const ALLOWED_SETTING_KEYS:');
    const end = source.indexOf('];', start);
    if (start === -1 || end === -1) throw new Error('ALLOWED_SETTING_KEYS not found');
    const constants = new Map<string, string>();
    for (const match of source.matchAll(/const ([A-Z_0-9]+): &str = "([^"]*)";/g)) {
      const name = match[1];
      const value = match[2];
      if (name !== undefined && value !== undefined) constants.set(name, value);
    }
    return [...source.slice(start, end).matchAll(/([A-Z_0-9]+),/g)].map((m) => {
      const resolved = m[1] === undefined ? undefined : constants.get(m[1]);
      if (resolved === undefined) throw new Error(`unresolved setting key constant ${m[1]}`);
      return resolved;
    });
  }

  const allowed = parseAllowedKeys(shellSource);

  it('contains exactly the shell-managed keys (the four prefs among them)', () => {
    // Exact set: any unknown key added later must be a deliberate edit on
    // both sides — the shell's own comment requires changing them together.
    expect(allowed).toEqual([
      'queue_state',
      'volume',
      'video.volume',
      'video.loop',
      'video.speed',
      'video.shuffle',
      'video.lastPlaylist',
    ]);
  });

  it('rejects keys outside the set', () => {
    // is_allowed_setting_key is a membership check, so a key absent here is
    // refused: no arbitrary rows, no planted settings from the webview.
    for (const unknownKey of ['user.theme', 'queue_state2', 'playlist.order', 'video.', '']) {
      expect(allowed).not.toContain(unknownKey);
    }
  });
});
