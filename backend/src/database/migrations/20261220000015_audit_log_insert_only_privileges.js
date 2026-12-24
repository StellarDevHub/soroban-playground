/**
 * Issue #2361: audit_log must be append-only at the database privilege
 * level, not just by application convention. 20261021000011_rls_policies.js
 * granted app_tenant full SELECT/INSERT/UPDATE/DELETE on audit_log (along
 * with the other RLS-protected tables it covers); that is correct for
 * projects/api_keys but defeats the hash-chain tamper-evidence guarantee for
 * audit_log, since a row with INSERT and UPDATE/DELETE both available can be
 * silently rewritten or removed by the same role that the application
 * connects as. Revoke UPDATE/DELETE on audit_log and the anchor table for
 * app_tenant, leaving SELECT/INSERT only.
 */
export async function up(knex) {
  if (knex.client.dialect !== 'postgresql') return;

  const roleExists = await knex.raw(
    `SELECT 1 FROM pg_roles WHERE rolname = 'app_tenant'`
  );
  if (roleExists.rows.length === 0) return;

  if (await knex.schema.hasTable('audit_log')) {
    await knex.raw(`REVOKE UPDATE, DELETE ON audit_log FROM app_tenant`);
    await knex.raw(`GRANT SELECT, INSERT ON audit_log TO app_tenant`);
  }
  if (await knex.schema.hasTable('audit_log_anchors')) {
    await knex.raw(
      `REVOKE UPDATE, DELETE ON audit_log_anchors FROM app_tenant`
    );
    await knex.raw(`GRANT SELECT, INSERT ON audit_log_anchors TO app_tenant`);
  }
}

export async function down(knex) {
  if (knex.client.dialect !== 'postgresql') return;

  const roleExists = await knex.raw(
    `SELECT 1 FROM pg_roles WHERE rolname = 'app_tenant'`
  );
  if (roleExists.rows.length === 0) return;

  if (await knex.schema.hasTable('audit_log')) {
    await knex.raw(
      `GRANT SELECT, INSERT, UPDATE, DELETE ON audit_log TO app_tenant`
    );
  }
  if (await knex.schema.hasTable('audit_log_anchors')) {
    await knex.raw(
      `GRANT SELECT, INSERT, UPDATE, DELETE ON audit_log_anchors TO app_tenant`
    );
  }
}
