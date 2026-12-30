/**
 * Minimal ambient declarations for the Node built-ins used by
 * persistence.test.ts. The repo deliberately ships no @types/node and adds
 * no dependencies; these declare only the members that suite uses. If a
 * real @types/node is ever introduced, these merge with it (overloads).
 */

declare module 'node:fs' {
  export function mkdtempSync(prefix: string): string;
  export function mkdirSync(path: string): void;
  export function copyFileSync(source: string, destination: string): void;
  export function existsSync(path: string): boolean;
  export function rmSync(
    path: string,
    options?: { recursive?: boolean; force?: boolean },
  ): void;
}

declare module 'node:os' {
  export function tmpdir(): string;
}

declare module 'node:path' {
  export function join(...parts: string[]): string;
}

declare module 'node:sqlite' {
  export class DatabaseSync {
    constructor(path: string);
    exec(sql: string): void;
    prepare(sql: string): {
      run(...params: unknown[]): unknown;
      get(...params: unknown[]): unknown;
      all(...params: unknown[]): unknown[];
    };
    close(): void;
  }
}
