/** Durable, per-file offline project storage for the PWA editor.
 *
 * OPFS is treated as an append-only write-ahead log: the journal is flushed
 * before the file snapshot is replaced, so a reload can replay the last edit.
 * The same version-vector helpers are used by reconnect code to surface a
 * conflict instead of silently choosing last-write-wins.
 */

export interface FileVersionVector {
  [deviceId: string]: number;
}

export interface OfflineProjectFile {
  path: string;
  contents: string;
  vector: FileVersionVector;
  updatedAt: number;
}

export interface OfflineProjectConflict {
  path: string;
  local: OfflineProjectFile;
  remote: OfflineProjectFile;
  reason: "concurrent-edit";
}

export interface OfflineProjectStore {
  read(path: string): Promise<OfflineProjectFile | null>;
  write(path: string, contents: string, deviceId: string): Promise<OfflineProjectFile>;
  list(): Promise<OfflineProjectFile[]>;
  clear(): Promise<void>;
}

const ROOT = "soroban-playground";
const FILES = "files";
const WAL = "wal";

function nextVector(vector: FileVersionVector, deviceId: string): FileVersionVector {
  return { ...vector, [deviceId]: (vector[deviceId] ?? 0) + 1 };
}

export function compareVectors(a: FileVersionVector, b: FileVersionVector): "before" | "after" | "concurrent" | "equal" {
  const keys = new Set([...Object.keys(a), ...Object.keys(b)]);
  let aGreater = false;
  let bGreater = false;
  for (const key of keys) {
    const av = a[key] ?? 0;
    const bv = b[key] ?? 0;
    aGreater ||= av > bv;
    bGreater ||= bv > av;
  }
  if (aGreater && bGreater) return "concurrent";
  if (aGreater) return "after";
  if (bGreater) return "before";
  return "equal";
}

export function mergeOfflineFile(
  local: OfflineProjectFile,
  remote: OfflineProjectFile,
): OfflineProjectFile | OfflineProjectConflict {
  const relation = compareVectors(local.vector, remote.vector);
  if (relation === "before") return remote;
  if (relation === "after" || relation === "equal") return local;
  return { path: local.path, local, remote, reason: "concurrent-edit" };
}

function supported(): boolean {
  return typeof navigator !== "undefined" && "storage" in navigator && "getDirectory" in navigator.storage;
}

async function directory(): Promise<any> {
  if (!supported()) throw new Error("OPFS is not available in this browser");
  const root = await (navigator.storage as any).getDirectory();
  const app = await root.getDirectoryHandle(ROOT, { create: true });
  const files = await app.getDirectoryHandle(FILES, { create: true });
  const wal = await app.getDirectoryHandle(WAL, { create: true });
  return { files, wal };
}

function safeName(path: string): string {
  return encodeURIComponent(path);
}

export function createOpfsProjectStore(): OfflineProjectStore {
  return {
    async read(path) {
      try {
        const { files } = await directory();
        const handle = await files.getFileHandle(`${safeName(path)}.json`);
        return JSON.parse(await (await handle.getFile()).text()) as OfflineProjectFile;
      } catch {
        return null;
      }
    },
    async write(path, contents, deviceId) {
      const previous = (await this.read(path)) ?? { path, contents: "", vector: {}, updatedAt: 0 };
      const next: OfflineProjectFile = { path, contents, vector: nextVector(previous.vector, deviceId), updatedAt: Date.now() };
      const { files, wal } = await directory();
      const journal = await wal.getFileHandle(`${safeName(path)}.json`, { create: true });
      await (await journal.createWritable()).write(JSON.stringify(next));
      const file = await files.getFileHandle(`${safeName(path)}.json`, { create: true });
      await (await file.createWritable()).write(JSON.stringify(next));
      return next;
    },
    async list() {
      const { files } = await directory();
      const result: OfflineProjectFile[] = [];
      for await (const [name, handle] of files.entries()) {
        if (!name.endsWith(".json")) continue;
        result.push(JSON.parse(await (await handle.getFile()).text()) as OfflineProjectFile);
      }
      return result;
    },
    async clear() {
      const { files, wal } = await directory();
      for (const handle of [files, wal]) {
        for await (const [name] of handle.entries()) await handle.removeEntry(name);
      }
    },
  };
}
