export async function up(knex) {
  const hasChecksum = await knex.schema.hasColumn(
    'yjs_document_updates',
    'checksum'
  );
  if (!hasChecksum) {
    await knex.schema.alterTable('yjs_document_updates', (table) => {
      table.string('checksum', 64);
    });
  }

  const hasCompactedThroughId = await knex.schema.hasColumn(
    'yjs_documents',
    'compacted_through_id'
  );
  if (!hasCompactedThroughId) {
    await knex.schema.alterTable('yjs_documents', (table) => {
      table.integer('compacted_through_id').notNullable().defaultTo(0);
    });
  }
}

export async function down(knex) {
  const hasChecksum = await knex.schema.hasColumn(
    'yjs_document_updates',
    'checksum'
  );
  if (hasChecksum) {
    await knex.schema.alterTable('yjs_document_updates', (table) => {
      table.dropColumn('checksum');
    });
  }

  const hasCompactedThroughId = await knex.schema.hasColumn(
    'yjs_documents',
    'compacted_through_id'
  );
  if (hasCompactedThroughId) {
    await knex.schema.alterTable('yjs_documents', (table) => {
      table.dropColumn('compacted_through_id');
    });
  }
}
