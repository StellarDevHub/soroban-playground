"use client";

import { useCallback, useEffect, useReducer, useState } from "react";

export type TxStatus = "pending" | "success" | "error";

export interface Transaction {
  id: string;
  label: string;
  status: TxStatus;
  hash?: string;
  error?: string;
  timestamp: number;
}

// ---------------------------------------------------------------------------
// Versioned storage schema
// ---------------------------------------------------------------------------

/** Current schema version. Bump when the Transaction shape changes. */
export const TX_TRACKER_SCHEMA_VERSION = 2;

/** Envelope written to localStorage. */
interface StoredEnvelope {
  version: number;
  transactions: Transaction[];
}

type State = {
  transactions: Transaction[];
  storagePressure: boolean;
};

type SetTransactionsAction = {
  type: "set";
  transactions: Transaction[];
};

type AddTransactionAction = {
  type: "add";
  transaction: Transaction;
};

type UpdateTransactionAction = {
  type: "update";
  id: string;
  update: Partial<Pick<Transaction, "status" | "hash" | "error">>;
};

type ClearTransactionsAction = {
  type: "clear";
};

type SetStoragePressureAction = {
  type: "storagePressure";
  value: boolean;
};

type Action =
  | SetTransactionsAction
  | AddTransactionAction
  | UpdateTransactionAction
  | ClearTransactionsAction
  | SetStoragePressureAction;

export const TX_TRACKER_STORAGE_KEY = "soroban-playground:tx-tracker";

/** Maximum number of transactions retained after LRU eviction. */
const MAX_STORED_TRANSACTIONS = 50;

// ---------------------------------------------------------------------------
// Type guard
// ---------------------------------------------------------------------------

function isTransaction(value: unknown): value is Transaction {
  if (typeof value !== "object" || value === null) return false;
  const v = value as Record<string, unknown>;
  return (
    typeof v.id === "string" &&
    typeof v.label === "string" &&
    (v.status === "pending" || v.status === "success" || v.status === "error") &&
    typeof v.timestamp === "number" &&
    (v.hash === undefined || typeof v.hash === "string") &&
    (v.error === undefined || typeof v.error === "string")
  );
}

// ---------------------------------------------------------------------------
// Schema migrations
// ---------------------------------------------------------------------------

/**
 * Migrate a raw parsed value from any historical schema version to the current
 * Transaction[] shape. Unknown or irrecoverable shapes are dropped gracefully.
 *
 * Version history:
 *   v1 — bare array (no envelope), no timestamp field guaranteed
 *   v2 — { version, transactions[] } envelope with all Transaction fields
 */
function migrateStoredData(raw: unknown): Transaction[] {
  // v2+ envelope
  if (
    raw !== null &&
    typeof raw === "object" &&
    !Array.isArray(raw) &&
    typeof (raw as Record<string, unknown>).version === "number"
  ) {
    const envelope = raw as StoredEnvelope;
    if (!Array.isArray(envelope.transactions)) return [];
    return envelope.transactions.filter(isTransaction);
  }

  // v1 — bare array (legacy; no envelope)
  if (Array.isArray(raw)) {
    return raw
      .filter(
        (item): item is Record<string, unknown> =>
          typeof item === "object" && item !== null,
      )
      .map((item) => ({
        id: typeof item.id === "string" ? item.id : `migrated_${Date.now()}_${Math.random().toString(36).slice(2, 5)}`,
        label: typeof item.label === "string" ? item.label : "Unknown",
        status:
          item.status === "pending" || item.status === "success" || item.status === "error"
            ? (item.status as TxStatus)
            : "error",
        hash: typeof item.hash === "string" ? item.hash : undefined,
        error: typeof item.error === "string" ? item.error : undefined,
        timestamp: typeof item.timestamp === "number" ? item.timestamp : Date.now(),
      }))
      .filter(isTransaction);
  }

  // Irrecoverable shape — drop entirely
  return [];
}

// ---------------------------------------------------------------------------
// LRU eviction
// ---------------------------------------------------------------------------

/**
 * Enforce the max-entries limit using LRU order (most-recent by timestamp
 * retained). Returns the evicted list and a flag indicating whether eviction
 * ran so callers can surface storage-pressure state.
 */
function applyLruEviction(transactions: Transaction[]): {
  kept: Transaction[];
  evicted: boolean;
} {
  if (transactions.length <= MAX_STORED_TRANSACTIONS) {
    return { kept: transactions, evicted: false };
  }
  const sorted = [...transactions].sort((a, b) => b.timestamp - a.timestamp);
  return { kept: sorted.slice(0, MAX_STORED_TRANSACTIONS), evicted: true };
}

// ---------------------------------------------------------------------------
// Persistence helpers
// ---------------------------------------------------------------------------

export function loadStoredTransactions(
  storage: Pick<Storage, "getItem"> | undefined = typeof window !== "undefined"
    ? window.localStorage
    : undefined,
): Transaction[] {
  if (!storage) return [];
  try {
    const raw = storage.getItem(TX_TRACKER_STORAGE_KEY);
    if (!raw) return [];
    const parsed: unknown = JSON.parse(raw);
    return migrateStoredData(parsed);
  } catch {
    // JSON parse failure or corrupted data — treat as empty
    return [];
  }
}

/**
 * Persist transactions to storage with the current versioned envelope.
 * Applies LRU eviction before writing so quota is never silently exceeded.
 * Returns true when eviction ran (caller can surface storage-pressure UI).
 */
export function saveStoredTransactions(
  transactions: Transaction[],
  storage: Pick<Storage, "setItem" | "removeItem"> | undefined = typeof window !== "undefined"
    ? window.localStorage
    : undefined,
): { evicted: boolean } {
  if (!storage) return { evicted: false };
  const { kept, evicted } = applyLruEviction(transactions);
  const envelope: StoredEnvelope = {
    version: TX_TRACKER_SCHEMA_VERSION,
    transactions: kept,
  };
  try {
    storage.setItem(TX_TRACKER_STORAGE_KEY, JSON.stringify(envelope));
  } catch {
    // QuotaExceeded — evict aggressively (keep only the 10 most recent) and retry once
    try {
      const { kept: minimal } = applyLruEviction(
        [...kept].sort((a, b) => b.timestamp - a.timestamp).slice(0, 10),
      );
      storage.setItem(
        TX_TRACKER_STORAGE_KEY,
        JSON.stringify({ version: TX_TRACKER_SCHEMA_VERSION, transactions: minimal }),
      );
    } catch {
      // Still failing — storage is unavailable; proceed in-memory only
    }
    return { evicted: true };
  }
  return { evicted };
}

// ---------------------------------------------------------------------------
// Reducer
// ---------------------------------------------------------------------------

function reducer(state: State, action: Action): State {
  switch (action.type) {
    case "set":
      return { ...state, transactions: action.transactions };
    case "add":
      return { ...state, transactions: [action.transaction, ...state.transactions] };
    case "update":
      return {
        ...state,
        transactions: state.transactions.map((tx) =>
          tx.id === action.id ? { ...tx, ...action.update } : tx,
        ),
      };
    case "clear":
      return { ...state, transactions: [] };
    case "storagePressure":
      return { ...state, storagePressure: action.value };
    default:
      return state;
  }
}

// ---------------------------------------------------------------------------
// Hook
// ---------------------------------------------------------------------------

export function useTransactionTracker() {
  const [state, dispatch] = useReducer(reducer, {
    transactions: [],
    storagePressure: false,
  });

  // Hydrate from localStorage on mount (with migration from any historical schema).
  useEffect(() => {
    const stored = loadStoredTransactions();
    if (stored.length > 0) {
      dispatch({ type: "set", transactions: stored });
    }
  }, []);

  // Persist every change; surface storage-pressure state when eviction runs.
  useEffect(() => {
    const { evicted } = saveStoredTransactions(state.transactions);
    if (evicted !== state.storagePressure) {
      dispatch({ type: "storagePressure", value: evicted });
    }
  }, [state.transactions]); // eslint-disable-line react-hooks/exhaustive-deps

  const addTx = useCallback((label: string): string => {
    const id = `tx_${Date.now()}_${Math.random().toString(36).slice(2, 7)}`;
    dispatch({
      type: "add",
      transaction: { id, label, status: "pending", timestamp: Date.now() },
    });
    return id;
  }, []);

  const updateTx = useCallback(
    (
      id: string,
      update: Partial<Pick<Transaction, "status" | "hash" | "error">>,
    ) => {
      dispatch({ type: "update", id, update });
    },
    [],
  );

  const clearTx = useCallback(() => dispatch({ type: "clear" }), []);

  /**
   * Dismiss the storage-pressure warning without clearing transactions.
   * Call this from the "Clear storage" CTA in the UI.
   */
  const dismissStoragePressure = useCallback(
    () => dispatch({ type: "storagePressure", value: false }),
    [],
  );

  return {
    transactions: state.transactions,
    storagePressure: state.storagePressure,
    addTx,
    updateTx,
    clearTx,
    dismissStoragePressure,
  };
}
