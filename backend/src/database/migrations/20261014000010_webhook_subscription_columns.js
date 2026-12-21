/**
 * Migration V010: Add missing columns to webhook_subscriptions.
 *
 * webhookService references `tenant_id`, `description` and
 * `consecutive_failures` on webhook_subscriptions, but the original V004
 * migration only created `id`, `url`, `events`, `secret` and `active`.
 * This migration is idempotent and back-fills the columns so existing
 * deployments do not break.
 */
export async function up(knex) {
  const hasColumn = async (column) => {
    const exists = await knex.raw('PRAGMA table_info(webhook_subscriptions)');
    const rows = exists && exists.length ? exists : [];
    return rows.some((row) => row.name === column);
  };

  if (!(await knex.schema.hasTable('webhook_subscriptions'))) {
    // Table does not exist yet; V004 will create it with the correct shape.
    return;
  }

  if (!(await hasColumn('tenant_id'))) {
    await knex.schema.table('webhook_subscriptions', (table) => {
      table.string('tenant_id', 64).notNullable().defaultTo('public');
    });
  }
  if (!(await hasColumn('description'))) {
    await knex.schema.table('webhook_subscriptions', (table) => {
      table.text('description').notNullable().defaultTo('');
    });
  }
  if (!(await hasColumn('consecutive_failures'))) {
    await knex.schema.table('webhook_subscriptions', (table) => {
      table
        .integer('consecutive_failures')
        .notNullable()
        .defaultTo(0)
        .comment('circuit-breaker counter');
    });
  }
}

export async function down(knex) {
  if (!(await knex.schema.hasTable('webhook_subscriptions'))) {
    return;
  }
  const hasColumn = async (column) => {
    const exists = await knex.raw('PRAGMA table_info(webhook_subscriptions)');
    const rows = exists && exists.length ? exists : [];
    return rows.some((row) => row.name === column);
  };
  if (await hasColumn('consecutive_failures')) {
    await knex.schema.table('webhook_subscriptions', (table) => {
      table.dropColumn('consecutive_failures');
    });
  }
  if (await hasColumn('description')) {
    await knex.schema.table('webhook_subscriptions', (table) => {
      table.dropColumn('description');
    });
  }
  if (await hasColumn('tenant_id')) {
    await knex.schema.table('webhook_subscriptions', (table) => {
      table.dropColumn('tenant_id');
    });
  }
}
