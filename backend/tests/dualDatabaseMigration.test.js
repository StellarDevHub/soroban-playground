import { jest } from '@jest/globals';
import MigrationService, {
  sanitizeIdentifier,
  sanitizeSql,
  parameterizeQuery,
  translateSqlForDialect,
} from '../src/services/migrationService.js';
import {
  up as dualSchemaUp,
  down as dualSchemaDown,
} from '../src/database/migrations/20260701000000_dual_dialect_schema.js';

describe('[BACKEND-240] Dual-Database Migration Engine (SQLite & PostgreSQL)', () => {
  describe('Dialect SQL translation', () => {
    it('maps SQLite DATETIME, BLOB, AUTOINCREMENT, and INSERT OR IGNORE to PostgreSQL', () => {
      const sqliteSql = `
        CREATE TABLE items (
          id INTEGER PRIMARY KEY AUTOINCREMENT,
          payload BLOB NOT NULL,
          created_at DATETIME DEFAULT CURRENT_TIMESTAMP
        );
        INSERT OR IGNORE INTO roles (name) VALUES ('admin');
      `;

      const pgSql = translateSqlForDialect(sqliteSql, 'postgresql');
      expect(pgSql).toContain('SERIAL PRIMARY KEY');
      expect(pgSql).toContain('BYTEA NOT NULL');
      expect(pgSql).toContain('TIMESTAMPTZ DEFAULT CURRENT_TIMESTAMP');
      expect(pgSql).toContain(
        "INSERT INTO roles (name) VALUES ('admin') ON CONFLICT DO NOTHING;"
      );

      // SQLite dialect remains unchanged
      const keptSqlite = translateSqlForDialect(sqliteSql, 'sqlite');
      expect(keptSqlite).toContain('INTEGER PRIMARY KEY AUTOINCREMENT');
      expect(keptSqlite).toContain('BLOB NOT NULL');
      expect(keptSqlite).toContain('DATETIME DEFAULT CURRENT_TIMESTAMP');
    });

    it('parameterizes positional placeholders for PostgreSQL while preserving SQLite', () => {
      const q = 'INSERT INTO _schema_migrations (version, checksum) VALUES (?, ?)';
      expect(parameterizeQuery(q, 'sqlite')).toBe(q);
      expect(parameterizeQuery(q, 'postgresql')).toBe(
        'INSERT INTO _schema_migrations (version, checksum) VALUES ($1, $2)'
      );
    });
  });

  describe('Query & identifier sanitization', () => {
    it('rejects unsafe SQL identifiers', () => {
      expect(() => sanitizeIdentifier('_schema_migrations')).not.toThrow();
      expect(() => sanitizeIdentifier('users; DROP TABLE users;--')).toThrow(
        /Invalid SQL identifier/
      );
      expect(() => sanitizeIdentifier('')).toThrow(/Invalid SQL identifier/);
    });

    it('strips null bytes and normalizes CRLF in SQL strings', () => {
      expect(sanitizeSql('SELECT 1;\0\r\n')).toBe('SELECT 1;');
    });
  });

  describe('Knex dialect-agnostic migration', () => {
    it.each(['sqlite3', 'pg'])(
      'runs up and down migrations cleanly on %s client',
      async (clientName) => {
        const createdTables = [];
        const droppedTables = [];
        const columnOps = [];

        const mockTable = () => ({
          increments: () => ({ primary: jest.fn() }),
          text: () => ({
            notNullable: () => ({
              unique: jest.fn(),
              defaultTo: jest.fn(),
            }),
          }),
          integer: () => ({
            notNullable: () => ({
              defaultTo: jest.fn(),
              references: () => ({
                inTable: () => ({ onDelete: jest.fn() }),
              }),
            }),
          }),
          timestamp: (col, opts) => {
            columnOps.push({ type: 'timestamp', col, opts });
            return { defaultTo: jest.fn() };
          },
          binary: (col) => {
            columnOps.push({ type: 'binary', col });
            return { notNullable: jest.fn() };
          },
          primary: jest.fn(),
        });

        const mockKnex = {
          client: { config: { client: clientName } },
          fn: { now: jest.fn().mockReturnValue('CURRENT_TIMESTAMP') },
          schema: {
            hasTable: jest.fn().mockResolvedValue(false),
            createTable: jest.fn(async (name, cb) => {
              createdTables.push(name);
              cb(mockTable());
            }),
            dropTableIfExists: jest.fn(async (name) => {
              droppedTables.push(name);
            }),
          },
        };

        await dualSchemaUp(mockKnex);
        expect(createdTables).toEqual([
          'users',
          'roles',
          'permissions',
          'role_permissions',
          'artifacts',
        ]);
        expect(columnOps).toContainEqual(
          expect.objectContaining({ type: 'binary', col: 'wasm_blob' })
        );
        expect(columnOps).toContainEqual(
          expect.objectContaining({
            type: 'timestamp',
            col: 'created_at',
            opts: { useTz: true },
          })
        );

        await dualSchemaDown(mockKnex);
        expect(droppedTables).toEqual([
          'artifacts',
          'role_permissions',
          'permissions',
          'roles',
          'users',
        ]);
      }
    );
  });

  describe('MigrationService dual-dialect execution', () => {
    it.each(['sqlite', 'postgresql'])(
      'creates migration table with dialect-appropriate DDL on %s',
      async (dialect) => {
        const executed = [];
        const mockDbService = {
          connect: jest.fn().mockResolvedValue(undefined),
          run: jest.fn(async (sql) => executed.push(sql)),
          all: jest.fn().mockResolvedValue([]),
        };

        const svc = new MigrationService(null, null, {
          dbService: mockDbService,
          dialect,
        });
        await svc.initialize();

        expect(executed).toHaveLength(1);
        if (dialect === 'postgresql') {
          expect(executed[0]).toContain('SERIAL PRIMARY KEY');
          expect(executed[0]).toContain('TIMESTAMPTZ DEFAULT CURRENT_TIMESTAMP');
        } else {
          expect(executed[0]).toContain('INTEGER PRIMARY KEY AUTOINCREMENT');
          expect(executed[0]).toContain('DATETIME DEFAULT CURRENT_TIMESTAMP');
        }
      }
    );
  });
});
