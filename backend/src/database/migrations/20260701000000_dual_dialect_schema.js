// Dialect-agnostic Knex schema migration supporting both SQLite and PostgreSQL.
// Maps timestamps to TIMESTAMPTZ (PostgreSQL) / DATETIME (SQLite) and binary
// payloads to BYTEA (PostgreSQL) / BLOB (SQLite) via Knex schema builder.

export async function up(knex) {
  if (!(await knex.schema.hasTable('users'))) {
    await knex.schema.createTable('users', (table) => {
      table.increments('id').primary();
      table.text('username').notNullable().unique();
      table.text('email').notNullable().unique();
      table.text('password_hash').notNullable();
      table.text('role').notNullable().defaultTo('user');
      table.integer('token_version').notNullable().defaultTo(0);
      table.timestamp('created_at', { useTz: true }).defaultTo(knex.fn.now());
      table.timestamp('updated_at', { useTz: true }).defaultTo(knex.fn.now());
    });
  }

  if (!(await knex.schema.hasTable('roles'))) {
    await knex.schema.createTable('roles', (table) => {
      table.increments('id').primary();
      table.text('name').notNullable().unique();
      table.text('description');
      table.timestamp('created_at', { useTz: true }).defaultTo(knex.fn.now());
      table.timestamp('updated_at', { useTz: true }).defaultTo(knex.fn.now());
    });
  }

  if (!(await knex.schema.hasTable('permissions'))) {
    await knex.schema.createTable('permissions', (table) => {
      table.increments('id').primary();
      table.text('name').notNullable().unique();
      table.text('description');
      table.timestamp('created_at', { useTz: true }).defaultTo(knex.fn.now());
      table.timestamp('updated_at', { useTz: true }).defaultTo(knex.fn.now());
    });
  }

  if (!(await knex.schema.hasTable('role_permissions'))) {
    await knex.schema.createTable('role_permissions', (table) => {
      table
        .integer('role_id')
        .notNullable()
        .references('id')
        .inTable('roles')
        .onDelete('CASCADE');
      table
        .integer('permission_id')
        .notNullable()
        .references('id')
        .inTable('permissions')
        .onDelete('CASCADE');
      table.primary(['role_id', 'permission_id']);
    });
  }

  if (!(await knex.schema.hasTable('artifacts'))) {
    await knex.schema.createTable('artifacts', (table) => {
      table.increments('id').primary();
      table.text('name').notNullable();
      table.binary('wasm_blob').notNullable(); // BLOB on SQLite, BYTEA on PostgreSQL
      table.timestamp('created_at', { useTz: true }).defaultTo(knex.fn.now());
    });
  }
}

export async function down(knex) {
  await knex.schema.dropTableIfExists('artifacts');
  await knex.schema.dropTableIfExists('role_permissions');
  await knex.schema.dropTableIfExists('permissions');
  await knex.schema.dropTableIfExists('roles');
  await knex.schema.dropTableIfExists('users');
}
