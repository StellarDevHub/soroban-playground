// Copyright (c) 2026 StellarDevTools
// SPDX-License-Identifier: MIT
//
// Sandboxed Rust compilation engine (issue #1330).
//
// Compilation no longer invokes `cargo` directly on the host OS. Two isolated
// execution modes are supported:
//
//   * docker  — cargo runs inside an ephemeral rootless Docker container with
//               hard resource caps (512MB RAM, 2 CPU cores, pid + no-new-privs
//               limits) and no network. This is the production path.
//   * process — best-effort fallback used when Docker is unavailable (local
//               dev, CI). The cargo process is spawned in its own process
//               group so the whole tree can be SIGKILLed on timeout.
//
// Both modes enforce a strict compilation timeout with a SIGTERM -> SIGKILL
// escalation, and both run through the shared child-process manager so no
// orphaned processes survive a crash or shutdown.

import { spawn } from 'child_process';
import fs from 'fs/promises';
import os from 'os';
import path from 'path';
import { trackChildProcess } from './childProcessManager.js';

const DOCKER_PROBE_TIMEOUT_MS = 3000;
const KILL_GRACE_MS = 2000;
const DOCKER_SANDBOX_IMAGE =
  process.env.COMPILE_SANDBOX_IMAGE || 'soroban-compile:latest';
const SANDBOX_MODE = (process.env.COMPILE_SANDBOX_MODE || 'auto').toLowerCase();
const SANDBOX_MEMORY_MB = Number.parseInt(
  process.env.COMPILE_SANDBOX_MEMORY_MB || '512',
  10
);
const SANDBOX_CPU_CORES = Number.parseInt(
  process.env.COMPILE_SANDBOX_CPU_CORES || '1',
  10
);
const SANDBOX_PIDS_LIMIT = Number.parseInt(
  process.env.COMPILE_SANDBOX_PIDS_LIMIT || '256',
  10
);
const SANDBOX_USER = process.env.COMPILE_SANDBOX_USER || '1000:1000';
// A hostile submission that writes unbounded stdout/stderr can fill the pipe
// buffer between the child and this process; once the pipe is full and
// nobody is reading past the cap, the child blocks on write() forever,
// defeating the wall-clock timeout below it (the child never exits, but it
// also never *runs* long enough to hit a CPU-based limit). Capping bytes and
// killing on breach closes that gap independently of the timeout.
const SANDBOX_OUTPUT_BYTE_CAP = Number.parseInt(
  process.env.COMPILE_SANDBOX_OUTPUT_BYTE_CAP || String(2 * 1024 * 1024),
  10
);

// Admission scoring (#2352): cheap, pre-compilation signal used to route a
// submission to the small-interactive pool or the separate batch pool, so one
// expensive crate graph can't occupy an interactive worker slot for the
// duration of a large build and starve small, fast requests behind it.
const ADMISSION_COMPLEXITY_THRESHOLD = Number.parseInt(
  process.env.COMPILE_ADMISSION_COMPLEXITY_THRESHOLD || '20000',
  10
);
// Each extra declared dependency pulls in its own crate graph, which costs
// far more compile time than the same number of source bytes would.
const ADMISSION_BYTES_PER_DEPENDENCY = 5000;

/**
 * Cheap, pre-compilation complexity score for admission scoring. Only looks
 * at signals available before `cargo build` ever runs: source size and
 * declared dependency count.
 */
export function estimateCompilationComplexity({ source = '', dependencies = {} } = {}) {
  const sourceBytes = Buffer.byteLength(String(source || ''), 'utf8');
  const dependencyCount =
    dependencies && typeof dependencies === 'object'
      ? Object.keys(dependencies).length
      : 0;
  return sourceBytes + dependencyCount * ADMISSION_BYTES_PER_DEPENDENCY;
}

/**
 * Classifies a complexity score into the queue/pool it should be admitted to.
 */
export function classifyCompilationAdmission(
  score,
  threshold = ADMISSION_COMPLEXITY_THRESHOLD
) {
  return score > threshold ? 'batch' : 'interactive';
}

/**
 * Validates and hardens a Cargo.toml string so untrusted contracts cannot
 * execute build scripts (`build.rs`) or pull in `[build-dependencies]`.
 * Throws if an explicit build script or `[build-dependencies]` section is
 * present; otherwise guarantees `build = false` under `[package]`.
 */
export function sanitizeCargoTomlForSandbox(cargoToml) {
  if (typeof cargoToml !== 'string' || cargoToml.trim().length === 0) {
    throw new Error('Invalid Cargo.toml: must be a non-empty string');
  }

  if (/^\s*\[build-dependencies(?:\.[^\]]+)?\]/m.test(cargoToml)) {
    throw new Error(
      'Sandbox policy violation: [build-dependencies] is forbidden during contract compilation'
    );
  }

  const buildDirectiveMatch = cargoToml.match(/^\s*build\s*=\s*(.+)$/m);
  if (buildDirectiveMatch) {
    const value = buildDirectiveMatch[1].split('#')[0].trim();
    if (value !== 'false') {
      throw new Error(
        'Sandbox policy violation: custom build scripts (build.rs) are disabled'
      );
    }
    return cargoToml;
  }

  if (/^\s*\[package\]/m.test(cargoToml)) {
    return cargoToml.replace(/^(\s*\[package\]\s*)$/m, '$1\nbuild = false');
  }

  return cargoToml;
}

/**
 * Rejects any crate workspace that contains a `build.rs` file to prevent
 * arbitrary host or container code execution during `cargo build`.
 */
export async function assertNoBuildScriptInWorkspace(crateRoot) {
  if (!crateRoot) return;
  const buildScriptPath = path.join(crateRoot, 'build.rs');
  try {
    await fs.access(buildScriptPath);
    throw new Error(
      'Sandbox policy violation: build.rs is forbidden in untrusted contract workspaces'
    );
  } catch (err) {
    if (err && err.code === 'ENOENT') {
      return;
    }
    throw err;
  }
}

let dockerProbe = null;

// Test-only hook: clears the cached docker-availability probe so each test
// starts from a clean slate.
export function resetSandboxStateForTests() {
  dockerProbe = null;
}

export function isDockerAvailable() {
  if (dockerProbe) return dockerProbe;
  dockerProbe = new Promise((resolve) => {
    const child = spawn(
      'docker',
      ['version', '--format', '{{.Server.Version}}'],
      {
        stdio: 'ignore',
        windowsHide: true,
      }
    );
    const timer = setTimeout(() => {
      child.kill('SIGKILL');
      resolve(false);
    }, DOCKER_PROBE_TIMEOUT_MS);
    child.once('error', () => {
      clearTimeout(timer);
      resolve(false);
    });
    child.once('close', (code) => {
      clearTimeout(timer);
      resolve(code === 0);
    });
  });
  return dockerProbe;
}

export function resolveSandboxMode(configuredMode = SANDBOX_MODE) {
  const mode = String(configuredMode || 'auto').toLowerCase();
  if (mode === 'docker' || mode === 'process') return Promise.resolve(mode);
  return isDockerAvailable().then((available) =>
    available ? 'docker' : 'process'
  );
}

// Builds the `docker run` argv for the sandboxed compile. The crate workspace
// is bind-mounted at /build so the resulting .wasm lands on the host temp dir
// without any extra copy step.
export function buildDockerArgs({
  workspaceDir,
  image = DOCKER_SANDBOX_IMAGE,
  memoryMb = SANDBOX_MEMORY_MB,
  cpuCores = SANDBOX_CPU_CORES,
  pidsLimit = SANDBOX_PIDS_LIMIT,
  user = SANDBOX_USER,
}) {
  return [
    'run',
    '--rm',
    '--network',
    'none',
    '--memory',
    `${memoryMb}m`,
    '--memory-swap',
    `${memoryMb}m`,
    '--cpus',
    `${cpuCores}`,
    '--pids-limit',
    `${pidsLimit}`,
    '--read-only',
    '--tmpfs',
    '/tmp:rw,size=256m',
    '--cap-drop',
    'ALL',
    '--security-opt',
    'no-new-privileges',
    '--user',
    user,
    '--env',
    'CARGO_HOME=/build/cargo-home',
    '--env',
    'CARGO_TARGET_DIR=/build/target',
    '--env',
    'RUSTFLAGS=',
    '--env',
    'CARGO_TERM_COLOR=never',
    '--env',
    'CARGO_NET_OFFLINE=true',
    '--env',
    `CARGO_BUILD_JOBS=${cpuCores}`,
    '--volume',
    `${workspaceDir}:/build`,
    '--workdir',
    '/build/crate',
    image,
    'cargo',
    'build',
    '--target',
    'wasm32-unknown-unknown',
    '--release',
    '--offline',
  ];
}

// POSIX resource-limit wrapper used by the process-mode fallback so untrusted
// builds can still be capped when Docker is not available. Returns the argv
// for `spawn('sh', ['-c', <command>])`.
export function buildProcessLimitWrapper({
  memoryMb = SANDBOX_MEMORY_MB,
  cpuCores = SANDBOX_CPU_CORES,
} = {}) {
  const limits = [
    `ulimit -v ${memoryMb * 1024} 2>/dev/null`,
    `ulimit -t ${cpuCores * 30} 2>/dev/null`,
  ];
  return `${limits.join('; ')}; exec cargo build --target wasm32-unknown-unknown --release --offline`;
}

function parseContainerId(output) {
  const match = String(output).match(/^([a-f0-9]{12,64})$/m);
  return match ? match[1] : null;
}

function killProcessTree(child, signal = 'SIGKILL') {
  if (!child || typeof child.pid !== 'number') return;
  if (process.platform === 'win32') {
    try {
      spawn('taskkill', ['/pid', String(child.pid), '/T', '/F'], {
        stdio: 'ignore',
        windowsHide: true,
      });
    } catch {
      /* best effort */
    }
    return;
  }
  try {
    // Negative pid targets the whole process group created via `detached`.
    process.kill(-child.pid, signal);
  } catch {
    try {
      child.kill(signal);
    } catch {
      /* best effort */
    }
  }
}

async function runDockerCompile({
  workspaceDir,
  env,
  timeoutMs,
  memoryMb,
  cpuCores,
  outputByteCap = SANDBOX_OUTPUT_BYTE_CAP,
}) {
  const args = buildDockerArgs({ workspaceDir, memoryMb, cpuCores });

  return new Promise((resolve, reject) => {
    const child = trackChildProcess(
      spawn('docker', args, {
        env,
        shell: false,
        windowsHide: true,
        stdio: ['ignore', 'pipe', 'pipe'],
      })
    );

    let stdout = '';
    let stderr = '';
    let timedOut = false;
    let outputCapped = false;
    let containerId = null;
    let memoryPeakBytes = 0;
    let outputBytes = 0;

    const interval = setInterval(() => {
      memoryPeakBytes = Math.max(memoryPeakBytes, process.memoryUsage().rss);
    }, 500);

    const hardKill = () => {
      if (containerId) {
        try {
          const kill = spawn('docker', ['kill', containerId], {
            stdio: 'ignore',
            windowsHide: true,
          });
          kill.unref?.();
        } catch {
          /* best effort */
        }
      }
      killProcessTree(child, 'SIGKILL');
    };

    const timer = setTimeout(() => {
      timedOut = true;
      killProcessTree(child, 'SIGTERM');
      setTimeout(hardKill, KILL_GRACE_MS).unref?.();
    }, timeoutMs);

    const checkOutputCap = (chunkLength) => {
      outputBytes += chunkLength;
      if (outputBytes > outputByteCap && !outputCapped) {
        outputCapped = true;
        // Kill immediately (no grace period): a process still writing past
        // the cap is either hostile or broken, and waiting risks the pipe
        // filling and the write()/our 'data' handler deadlocking first.
        hardKill();
      }
    };

    child.stdout.on('data', (chunk) => {
      checkOutputCap(chunk.length);
      if (!outputCapped) {
        stdout += chunk.toString();
        containerId ||= parseContainerId(stdout);
      }
    });
    child.stderr.on('data', (chunk) => {
      checkOutputCap(chunk.length);
      if (!outputCapped) stderr += chunk.toString();
    });
    child.on('error', (error) => {
      clearTimeout(timer);
      clearInterval(interval);
      reject(error);
    });
    child.on('close', (code) => {
      clearTimeout(timer);
      clearInterval(interval);
      if (outputCapped) {
        reject(
          new Error(
            `Compilation output exceeded ${outputByteCap} bytes and was terminated`
          )
        );
        return;
      }
      if (timedOut) {
        reject(new Error(`Compilation timed out after ${timeoutMs}ms`));
        return;
      }
      if (code !== 0) {
        reject(
          new Error(stderr || stdout || `docker run exited with code ${code}`)
        );
        return;
      }
      resolve({
        logs: (stdout + '\n' + stderr).split('\n').filter(Boolean),
        memoryPeakBytes,
      });
    });
  });
}

function runProcessCompile({
  crateRoot,
  env,
  timeoutMs,
  memoryMb,
  cpuCores,
  useLimitWrapper,
  outputByteCap = SANDBOX_OUTPUT_BYTE_CAP,
}) {
  const wrappedCommand = useLimitWrapper
    ? buildProcessLimitWrapper({ memoryMb, cpuCores })
    : null;

  const child = trackChildProcess(
    wrappedCommand
      ? spawn('sh', ['-c', wrappedCommand], {
          cwd: crateRoot,
          shell: false,
          windowsHide: true,
          detached: process.platform !== 'win32',
          env,
        })
      : spawn(
          'cargo',
          [
            'build',
            '--target',
            'wasm32-unknown-unknown',
            '--release',
            '--offline',
          ],
          {
            cwd: crateRoot,
            shell: false,
            windowsHide: true,
            detached: process.platform !== 'win32',
            env,
          }
        )
  );

  return new Promise((resolve, reject) => {
    let stdout = '';
    let stderr = '';
    let timedOut = false;
    let outputCapped = false;
    let memoryPeakBytes = 0;
    let outputBytes = 0;

    const interval = setInterval(() => {
      memoryPeakBytes = Math.max(memoryPeakBytes, process.memoryUsage().rss);
    }, 500);

    const hardKill = () => killProcessTree(child, 'SIGKILL');

    const timer = setTimeout(() => {
      timedOut = true;
      killProcessTree(child, 'SIGTERM');
      setTimeout(hardKill, KILL_GRACE_MS).unref?.();
    }, timeoutMs);

    const checkOutputCap = (chunkLength) => {
      outputBytes += chunkLength;
      if (outputBytes > outputByteCap && !outputCapped) {
        outputCapped = true;
        hardKill();
      }
    };

    child.stdout?.on('data', (chunk) => {
      checkOutputCap(chunk.length);
      if (!outputCapped) stdout += chunk.toString();
    });
    child.stderr?.on('data', (chunk) => {
      checkOutputCap(chunk.length);
      if (!outputCapped) stderr += chunk.toString();
    });
    child.on('error', (error) => {
      clearTimeout(timer);
      clearInterval(interval);
      reject(error);
    });
    child.on('close', (code) => {
      clearTimeout(timer);
      clearInterval(interval);
      if (outputCapped) {
        reject(
          new Error(
            `Compilation output exceeded ${outputByteCap} bytes and was terminated`
          )
        );
        return;
      }
      if (timedOut) {
        reject(new Error(`Compilation timed out after ${timeoutMs}ms`));
        return;
      }
      if (code !== 0) {
        reject(new Error(stderr || stdout || `cargo exited with code ${code}`));
        return;
      }
      resolve({
        logs: (stdout + '\n' + stderr).split('\n').filter(Boolean),
        memoryPeakBytes,
      });
    });
  });
}

/**
 * Runs `cargo build --target wasm32-unknown-unknown --release` inside the
 * chosen sandbox. Resolves `{ logs }` on success and rejects with the captured
 * output (or a timeout error) on failure.
 */
export async function runSandboxedCargoBuild({
  crateRoot,
  workspaceDir = crateRoot,
  env,
  timeoutMs = 30000,
  memoryMb = SANDBOX_MEMORY_MB,
  cpuCores = SANDBOX_CPU_CORES,
  outputByteCap = SANDBOX_OUTPUT_BYTE_CAP,
  mode,
  useLimitWrapper = process.platform !== 'win32' &&
    process.env.DISABLE_SANDBOX_LIMITS !== 'true',
}) {
  await assertNoBuildScriptInWorkspace(crateRoot);
  const resolvedMode = await resolveSandboxMode(mode);

  if (resolvedMode === 'docker') {
    return runDockerCompile({
      workspaceDir,
      env,
      timeoutMs,
      memoryMb,
      cpuCores,
      outputByteCap,
    });
  }

  return runProcessCompile({
    crateRoot,
    env,
    timeoutMs,
    memoryMb,
    cpuCores,
    outputByteCap,
    useLimitWrapper,
  });
}

export function getSandboxDefaults() {
  return {
    mode: SANDBOX_MODE,
    image: DOCKER_SANDBOX_IMAGE,
    memoryMb: SANDBOX_MEMORY_MB,
    cpuCores: SANDBOX_CPU_CORES,
    pidsLimit: SANDBOX_PIDS_LIMIT,
    user: SANDBOX_USER,
    timeoutMs: Number.parseInt(process.env.COMPILE_TIMEOUT_MS || '30000', 10),
    tempRoot: process.env.TMP_BUILD_DIR || os.tmpdir(),
    tempPrefix: process.env.COMPILE_TEMP_DIR_PREFIX || '.tmp_compile_',
    outputByteCap: SANDBOX_OUTPUT_BYTE_CAP,
    admissionComplexityThreshold: ADMISSION_COMPLEXITY_THRESHOLD,
  };
}
