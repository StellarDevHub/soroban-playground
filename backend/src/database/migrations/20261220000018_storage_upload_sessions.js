export async function up(knex) {
  if (!(await knex.schema.hasTable('storage_upload_sessions'))) {
    await knex.schema.createTable('storage_upload_sessions', (table) => {
      table.increments('id').primary();
      table.string('upload_id', 512).notNullable();
      table.string('bucket', 256).notNullable();
      table.string('object_key', 1024).notNullable();
      table
        .enum('status', [
          'initiated',
          'completed',
          'aborted',
          'checksum_rejected',
          'quarantined',
          'purged',
        ])
        .notNullable()
        .defaultTo('initiated');
      table.string('expected_sha256_base64', 128);
      table.string('actual_sha256_base64', 128);
      table.bigInteger('bytes').notNullable().defaultTo(0);
      table.timestamp('created_at').defaultTo(knex.fn.now());
      table.timestamp('completed_at');
      table.timestamp('quarantined_at');
      table.timestamp('purged_at');
      table.index(['status', 'created_at'], 'idx_storage_sessions_status');
      table.index(['bucket', 'object_key'], 'idx_storage_sessions_key');
    });
  }
}

export async function down(knex) {
  await knex.schema.dropTableIfExists('storage_upload_sessions');
}
