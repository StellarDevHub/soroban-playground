/**
 * Migration: dead-letter storage for poison ledger entries (#2348)
 *
 * `entry_id` on contract_events gives the indexer's insert a stable key to
 * upsert against, so replaying a quarantined entry (see
 * ledger_ingestion_gaps below) after a parser fix is a no-op if it already
 * made it into contract_events through the normal live-poll path.
 */

export async function up(knex) {
  if (await knex.schema.hasTable('contract_events')) {
    const hasEntryId = await knex.schema.hasColumn(
      'contract_events',
      'entry_id'
    );
    if (!hasEntryId) {
      await knex.schema.alterTable('contract_events', (table) => {
        table.string('entry_id', 255).nullable();
      });
      // Partial unique index: only rows that record an entry_id participate
      // in the uniqueness constraint, so pre-migration rows (entry_id NULL)
      // are unaffected.
      await knex.schema.raw(
        'CREATE UNIQUE INDEX IF NOT EXISTS idx_ce_entry_id_unique ON contract_events(entry_id) WHERE entry_id IS NOT NULL'
      );
    }
  }

  if (!(await knex.schema.hasTable('ledger_ingestion_gaps'))) {
    await knex.schema.createTable('ledger_ingestion_gaps', (table) => {
      table.increments('id').primary();
      table.integer('ledger_sequence').nullable();
      table.string('entry_id', 255).notNullable();
      table.text('raw_payload').notNullable();
      table.string('failure_class', 50).notNullable();
      table.text('failure_message').nullable();
      table.integer('attempts').notNullable().defaultTo(1);
      table.timestamp('quarantined_at').defaultTo(knex.fn.now());
      table.timestamp('replayed_at').nullable();
      table.string('replay_outcome', 20).nullable();
      table.text('replay_error').nullable();

      table.index('entry_id', 'idx_lig_entry_id');
      table.index('replayed_at', 'idx_lig_replayed_at');
    });
  }
}

export async function down(knex) {
  await knex.schema.dropTableIfExists('ledger_ingestion_gaps');
  if (await knex.schema.hasTable('contract_events')) {
    await knex.schema.raw('DROP INDEX IF EXISTS idx_ce_entry_id_unique');
    const hasEntryId = await knex.schema.hasColumn(
      'contract_events',
      'entry_id'
    );
    if (hasEntryId) {
      await knex.schema.alterTable('contract_events', (table) => {
        table.dropColumn('entry_id');
      });
    }
  }
}
