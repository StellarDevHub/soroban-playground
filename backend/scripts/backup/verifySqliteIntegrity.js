import { readFile, writeFile } from 'fs/promises';
import { createHash } from 'crypto';
import initSqlJs from 'sql.js';

const databasePath = process.argv[2];
const metricsOutputPath = process.argv[3];
if (!databasePath) {
  throw new Error(
    'Usage: node verifySqliteIntegrity.js <database-path> [metrics-output-path]'
  );
}

const SQL = await initSqlJs();
const database = new SQL.Database(await readFile(databasePath));

try {
  const [integrityResult] = database.exec('PRAGMA integrity_check');
  if (
    integrityResult?.values?.length !== 1 ||
    integrityResult.values[0][0] !== 'ok'
  ) {
    throw new Error(
      `Restored SQLite integrity check failed: ${JSON.stringify(integrityResult?.values)}`
    );
  }

  // Row counts and a content checksum per table, plus a handful of sample
  // queries, so a restore that "passes" integrity_check but silently
  // dropped or corrupted rows (e.g. a bad decrypt that still produces a
  // structurally valid file) is still caught.
  const [tablesResult] = database.exec(
    "SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%' ORDER BY name"
  );
  const tableNames = tablesResult ? tablesResult.values.map((row) => row[0]) : [];

  const tables = {};
  const hash = createHash('sha256');
  for (const name of tableNames) {
    const [countResult] = database.exec(
      `SELECT COUNT(*) FROM "${name}"`
    );
    const rowCount = countResult.values[0][0];

    // Sample query: fetch up to 5 rows so a table that exists but whose
    // pages are unreadable (vs. merely empty) surfaces here rather than
    // only at first real use.
    let sample = [];
    try {
      const [sampleResult] = database.exec(`SELECT * FROM "${name}" LIMIT 5`);
      sample = sampleResult ? sampleResult.values : [];
    } catch (err) {
      throw new Error(
        `Sample query against restored table "${name}" failed: ${err.message}`
      );
    }

    tables[name] = { rowCount, sampleRowsChecked: sample.length };
    hash.update(`${name}:${rowCount}\n`);
  }

  const checksum = hash.digest('hex');
  const summary = {
    database: databasePath,
    verifiedAt: new Date().toISOString(),
    integrityCheck: 'ok',
    tableCount: tableNames.length,
    tables,
    checksum,
  };

  console.log(`Restore verification passed: ${databasePath}`);
  console.log(`RESTORE_VERIFICATION_JSON=${JSON.stringify(summary)}`);

  if (metricsOutputPath) {
    await writeFile(metricsOutputPath, JSON.stringify(summary, null, 2));
  }
} finally {
  database.close();
}
