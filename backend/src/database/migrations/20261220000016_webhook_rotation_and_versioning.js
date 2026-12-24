/**
 * Issue #2360: webhook_subscriptions gains the columns needed for
 * zero-downtime secret rotation and payload-schema versioning, and
 * webhook_deliveries gains per-delivery event correlation and the version
 * each payload was actually rendered at.
 *
 * Follows the hasColumn-guarded ALTER TABLE pattern from
 * 20261014000010_webhook_subscription_columns.js so this stays idempotent
 * on both SQLite and PostgreSQL.
 */
export async function up(knex) {
  const hasColumn = async (table, column) => knex.schema.hasColumn(table, column);

  if (await knex.schema.hasTable('webhook_subscriptions')) {
    if (!(await hasColumn('webhook_subscriptions', 'previous_secret'))) {
      await knex.schema.table('webhook_subscriptions', (table) => {
        table
          .string('previous_secret', 255)
          .nullable()
          .comment('Prior HMAC secret, still signed during the rotation grace window');
      });
    }
    if (!(await hasColumn('webhook_subscriptions', 'secret_rotated_at'))) {
      await knex.schema.table('webhook_subscriptions', (table) => {
        table.timestamp('secret_rotated_at').nullable();
      });
    }
    if (!(await hasColumn('webhook_subscriptions', 'payload_version'))) {
      await knex.schema.table('webhook_subscriptions', (table) => {
        table
          .integer('payload_version')
          .notNullable()
          .defaultTo(1)
          .comment('Payload schema version this subscriber currently expects');
      });
    }
  }

  if (await knex.schema.hasTable('webhook_deliveries')) {
    if (!(await hasColumn('webhook_deliveries', 'event_id'))) {
      await knex.schema.table('webhook_deliveries', (table) => {
        table
          .string('event_id', 64)
          .nullable()
          .comment('Correlates every delivery fanned out from the same source event');
      });
    }
    if (!(await hasColumn('webhook_deliveries', 'payload_version'))) {
      await knex.schema.table('webhook_deliveries', (table) => {
        table
          .integer('payload_version')
          .notNullable()
          .defaultTo(1)
          .comment('Payload schema version this delivery was rendered at');
      });
    }
    await knex.raw(
      'CREATE INDEX IF NOT EXISTS idx_webhook_deliveries_event_id ON webhook_deliveries (event_id)'
    );
  }
}

export async function down(knex) {
  if (await knex.schema.hasTable('webhook_deliveries')) {
    await knex.raw('DROP INDEX IF EXISTS idx_webhook_deliveries_event_id');
    const hasColumn = async (column) =>
      knex.schema.hasColumn('webhook_deliveries', column);
    if (await hasColumn('payload_version')) {
      await knex.schema.table('webhook_deliveries', (table) => {
        table.dropColumn('payload_version');
      });
    }
    if (await hasColumn('event_id')) {
      await knex.schema.table('webhook_deliveries', (table) => {
        table.dropColumn('event_id');
      });
    }
  }

  if (await knex.schema.hasTable('webhook_subscriptions')) {
    const hasColumn = async (column) =>
      knex.schema.hasColumn('webhook_subscriptions', column);
    if (await hasColumn('payload_version')) {
      await knex.schema.table('webhook_subscriptions', (table) => {
        table.dropColumn('payload_version');
      });
    }
    if (await hasColumn('secret_rotated_at')) {
      await knex.schema.table('webhook_subscriptions', (table) => {
        table.dropColumn('secret_rotated_at');
      });
    }
    if (await hasColumn('previous_secret')) {
      await knex.schema.table('webhook_subscriptions', (table) => {
        table.dropColumn('previous_secret');
      });
    }
  }
}
