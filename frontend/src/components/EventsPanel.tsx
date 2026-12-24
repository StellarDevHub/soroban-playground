"use client";

/**
 * EventsPanel
 *
 * Displays real-time on-chain events from the indexer's /ws/events endpoint.
 * Uses the useEventStream hook for WebSocket push delivery with automatic
 * reconnection and REST polling fallback.
 *
 * Drop into any page that needs live event visibility:
 *
 *   <EventsPanel
 *     contractId={contractId}         // optional filter
 *     wsUrl="ws://localhost:3001/ws/events"
 *     restUrl="http://localhost:3001/events"
 *   />
 */

import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { Activity, Trash2 } from "lucide-react";
import { useEventStream } from "@/hooks/useEventStream";
import { ConnectionBadge } from "@/components/ConnectionBadge";
import type { WsEvent } from "@/workers/eventStream.worker";

// ── Props ─────────────────────────────────────────────────────────────────────

interface EventsPanelProps {
  wsUrl?: string;
  restUrl?: string;
  contractId?: string;
  eventType?: string;
  /** Maximum visible events (default 200) */
  maxEvents?: number;
  className?: string;
}

// ── Helpers ───────────────────────────────────────────────────────────────────

const DEFAULT_WS_URL =
  typeof window !== "undefined"
    ? `ws://${window.location.hostname}:3001/ws/events`
    : "ws://localhost:3001/ws/events";

function formatLedger(n: number): string {
  return `#${n.toLocaleString()}`;
}

function relativeTime(iso: string): string {
  const diff = Date.now() - new Date(iso).getTime();
  if (diff < 1000) return "just now";
  if (diff < 60_000) return `${Math.floor(diff / 1000)}s ago`;
  if (diff < 3_600_000) return `${Math.floor(diff / 60_000)}m ago`;
  return new Date(iso).toLocaleTimeString();
}

const EVENT_TYPE_COLORS: Record<string, string> = {
  transfer:    "bg-blue-500/20 text-blue-300 border-blue-700/40",
  mint:        "bg-green-500/20 text-green-300 border-green-700/40",
  burn:        "bg-red-500/20 text-red-300 border-red-700/40",
  swap:        "bg-purple-500/20 text-purple-300 border-purple-700/40",
  invoke:      "bg-amber-500/20 text-amber-300 border-amber-700/40",
  deploy:      "bg-cyan-500/20 text-cyan-300 border-cyan-700/40",
};

function eventTypeClass(type: string): string {
  return EVENT_TYPE_COLORS[type.toLowerCase()] ??
    "bg-slate-700/40 text-slate-300 border-slate-600/40";
}

// ── Event row ─────────────────────────────────────────────────────────────────

function EventRow({ event }: { event: WsEvent }) {
  const [expanded, setExpanded] = useState(false);

  const parsedData = useMemo(() => {
    if (event.type === "quorum_update") {
      return JSON.stringify(event, null, 2);
    }
    try {
      return JSON.stringify(JSON.parse(event.data), null, 2);
    } catch {
      return event.data;
    }
  }, [event]);

  const eventType = event.type === "event" ? event.event_type : event.type;
  const contractId = event.type === "event" ? event.contract_id : event.id;
  const ledger = event.type === "event" ? event.ledger : 0;
  const timestamp = event.type === "event" ? event.ledger_closed_at : event.created_at;

  return (
    <div
      className="group border-b border-white/5 px-4 py-2.5 hover:bg-white/[0.03] transition-colors cursor-pointer"
      onClick={() => setExpanded((p) => !p)}
    >
      {/* Main row */}
      <div className="flex items-center gap-3 min-w-0">
        {/* Event type badge */}
        <span className={`flex-shrink-0 rounded-full border px-2 py-0.5 text-[10px] font-semibold uppercase tracking-wider ${eventTypeClass(eventType)}`}>
          {eventType}
        </span>

        {/* Contract ID (truncated) */}
        <span className="font-mono text-[11px] text-slate-400 truncate max-w-[130px]">
          {contractId.slice(0, 8)}…{contractId.slice(-4)}
        </span>

        {/* Ledger */}
        <span className="text-[11px] text-slate-500 flex-shrink-0">
          {ledger > 0 ? formatLedger(ledger) : "System"}
        </span>

        {/* Timestamp */}
        <span className="ml-auto flex-shrink-0 text-[10px] text-slate-600">
          {relativeTime(timestamp)}
        </span>

        {/* Expand indicator */}
        <span className="flex-shrink-0 text-slate-600 text-[10px]">
          {expanded ? "▲" : "▼"}
        </span>
      </div>

      {/* Expanded data */}
      {expanded && (
        <pre className="mt-2 rounded-lg bg-slate-900 p-3 text-[11px] text-slate-300 overflow-x-auto whitespace-pre-wrap break-all">
          {parsedData}
        </pre>
      )}
    </div>
  );
}

// ── Panel ─────────────────────────────────────────────────────────────────────

export function EventsPanel({
  wsUrl = DEFAULT_WS_URL,
  restUrl,
  contractId,
  eventType,
  maxEvents = 200,
  className = "",
}: EventsPanelProps) {
  const { events, status, droppedCount, clearEvents, reconnect } = useEventStream({
    url: wsUrl,
    contractId,
    eventType,
    fallbackRestUrl: restUrl,
    pollIntervalMs: 5000,
  });

  // Keep the list capped at maxEvents.
  const capped = useMemo(
    () => (events.length > maxEvents ? events.slice(-maxEvents) : events),
    [events, maxEvents],
  );

  // Auto-scroll to bottom on new events.
  const listRef = useRef<HTMLDivElement | null>(null);
  const [autoScroll, setAutoScroll] = useState(true);
  const [missedCount, setMissedCount] = useState(0);
  const anchorIndexRef = useRef(0);
  const previousLengthRef = useRef(filteredEvents.length);
  const [visibleEvents, setVisibleEvents] = useState(capped);
  const [missedCount, setMissedCount] = useState(0);
  const anchorRef = useRef<{ id: string; offset: number } | null>(null);
  const frameRef = useRef<number | null>(null);

  useEffect(() => {
    if (frameRef.current !== null) cancelAnimationFrame(frameRef.current);
    frameRef.current = requestAnimationFrame(() => {
      if (!autoScroll && capped.length > visibleEvents.length) setMissedCount((count) => count + (capped.length - visibleEvents.length));
      setVisibleEvents(capped);
      frameRef.current = null;
    });
  }, [autoScroll, filteredEvents.length]);

  useEffect(() => {
    const delta = filteredEvents.length - previousLengthRef.current;
    if (delta > 0 && !autoScroll) setMissedCount((count) => count + delta);
    if (autoScroll) setMissedCount(0);
    if (!autoScroll && filteredEvents.length > 0) {
      listRef.current?.scrollToRow({ index: Math.min(anchorIndexRef.current, filteredEvents.length - 1), align: "start" });
    }
    previousLengthRef.current = filteredEvents.length;
  }, [autoScroll, filteredEvents.length]);

  const handleRowsRendered = useCallback(
    ({ startIndex, stopIndex }: { startIndex: number; stopIndex: number }) => {
      anchorIndexRef.current = startIndex;
      setAutoScroll(stopIndex >= filteredEvents.length - 1);
    },
    [filteredEvents.length],
  );

  const eventRowProps = useMemo(
    () => ({
      events: filteredEvents,
      expandedEventId,
      onToggle: (eventId: string) =>
        setExpandedEventId((current) =>
          current === eventId ? null : eventId,
        ),
    }),
    [expandedEventId, filteredEvents],
  );
    return () => { if (frameRef.current !== null) cancelAnimationFrame(frameRef.current); };
  }, [capped, autoScroll, visibleEvents.length]);

  useEffect(() => {
    if (!autoScroll || !listRef.current) return;
    listRef.current.scrollTop = listRef.current.scrollHeight;
  }, [capped.length, autoScroll]);

  useLayoutEffect(() => {
    const anchor = anchorRef.current;
    if (!anchor || !listRef.current) return;
    const node = listRef.current.querySelector<HTMLElement>(`[data-event-id="${CSS.escape(anchor.id)}"]`);
    if (node) listRef.current.scrollTop = node.offsetTop - anchor.offset;
  }, [visibleEvents]);

  const handleScroll = useCallback((e: React.UIEvent<HTMLDivElement>) => {
    const el = e.currentTarget;
    const atBottom = el.scrollHeight - el.clientHeight - el.scrollTop < 40;
    const first = el.querySelector<HTMLElement>("[data-event-id]");
    if (first) anchorRef.current = { id: first.dataset.eventId || "", offset: first.offsetTop - el.scrollTop };
    setAutoScroll(atBottom);
    if (atBottom) setMissedCount(0);
  }, []);

  return (
    <div className={`flex flex-col rounded-xl border border-white/10 bg-slate-950 overflow-hidden ${className}`}>
      {/* Header */}
      <div className="flex items-center justify-between gap-3 border-b border-white/10 px-4 py-2.5 bg-slate-900">
        <div className="flex items-center gap-2 text-xs font-medium text-slate-300 uppercase tracking-wider">
          <Activity size={13} />
          <span>Live Events</span>
          {capped.length > 0 && (
            <span className="rounded-full bg-slate-700 px-1.5 py-0.5 text-[10px] text-slate-400">
              {capped.length}
            </span>
          )}
        </div>
        <p className="sr-only" role="status" aria-live="polite">{visibleEvents.length} events loaded{missedCount ? `, ${missedCount} new events waiting` : ""}</p>

        <div className="flex items-center gap-2">
          <ConnectionBadge
            status={status}
            droppedCount={droppedCount}
            onReconnect={reconnect}
          />
          {!autoScroll && missedCount > 0 && <button type="button" onClick={() => { setAutoScroll(true); setMissedCount(0); if (listRef.current) listRef.current.scrollTop = listRef.current.scrollHeight; }} className="rounded bg-blue-600 px-2 py-1 text-[10px] text-white">Jump to live ({missedCount})</button>}
          <button
            onClick={clearEvents}
            title="Clear events"
            className="rounded p-1 text-slate-500 hover:text-slate-300 hover:bg-white/5 transition"
            type="button"
          >
            <Trash2 size={13} />
          </button>
        </div>
      </div>

      {/* Event list */}
      <div
        ref={listRef}
        onScroll={handleScroll}
        className="flex-1 overflow-y-auto min-h-[200px] max-h-[360px]"
      >
        {capped.length === 0 ? (
          <p className="px-4 py-6 text-center text-[13px] text-slate-600 italic">
            {status === "connecting" || status === "reconnecting"
              ? "Connecting to event stream…"
              : "No events yet. Waiting for on-chain activity."}
          </p>
        ) : (
          <div className="h-[360px] min-h-[200px]" onWheel={() => setAutoScroll(false)}>
            {status === "fallback" && (
              <div className="px-4 py-1.5 text-[10px] text-center text-blue-300 bg-blue-500/10 border-b border-white/5">
                WebSocket disconnected. Falling back to REST polling.
              </div>
            )}
            {!autoScroll && missedCount > 0 && (
              <button
                type="button"
                className="absolute z-10 right-6 mt-2 rounded bg-cyan-600 px-2 py-1 text-[11px] text-white shadow"
                onClick={() => { setAutoScroll(true); setMissedCount(0); listRef.current?.scrollToRow({ index: filteredEvents.length - 1, align: "end" }); }}
                aria-label={`Jump to live events, ${missedCount} new events`}
              >
                Jump to live · {missedCount} new
              </button>
            )}
            <List
              listRef={listRef}
              onRowsRendered={handleRowsRendered}
              defaultHeight={360}
              overscanCount={5}
              rowComponent={EventRow}
              rowCount={filteredEvents.length}
              rowHeight={rowHeight}
              rowProps={eventRowProps}
              style={{ height: 360 }}
            />
          </div>
          visibleEvents.map((event) => <div key={event.id} data-event-id={event.id}><EventRow event={event} /></div>)
        )}
      </div>
    </div>
  );
}
