// Sessions Viewer · opencode watch plugin
//
// Loaded by opencode at startup from ~/.config/opencode/plugins/.
// Bridges opencode session events into the app's turn-signals.jsonl so the
// desktop app can show watch status. Signal path is baked in at install time
// (see install_turn_hooks in turn.rs); observability must never break opencode.
import { appendFileSync, mkdirSync } from "node:fs";
import { dirname } from "node:path";

const SIGNAL_PATH = __SIGNAL_PATH__;

// Deduplicate per-session state so repeated idle/busy events don't bloat the file.
const lastState = new Map();

function emit(sessionID, state, directory) {
  if (!sessionID) return;
  if (lastState.get(sessionID) === state) return;
  lastState.set(sessionID, state);
  try {
    const payload = {
      agent: "opencode",
      path: `opencode://${sessionID}`,
      state,
      source: "hook",
      sessionId: sessionID,
      ...(directory ? { cwd: directory } : {}),
    };
    mkdirSync(dirname(SIGNAL_PATH), { recursive: true });
    appendFileSync(SIGNAL_PATH, JSON.stringify(payload) + "\n", "utf8");
  } catch (_) {
    // Observability: never block the agent.
  }
}

export const CcSessionsViewerWatch = async ({ directory }) => {
  return {
    event: async ({ event }) => {
      const type = event.type;
      const props = event.properties || {};
      try {
        if (type === "session.status") {
          const status = props.status && props.status.type;
          if (status === "busy") emit(props.sessionID, "started", directory);
          else if (status === "idle") emit(props.sessionID, "completed", directory);
        } else if (type === "session.idle") {
          emit(props.sessionID, "completed", directory);
        } else if (type === "session.error") {
          emit(props.sessionID, "failed", directory);
        } else if (type === "permission.updated") {
          emit(props.sessionID, "blocked", directory);
        }
      } catch (_) {
        // Never let plugin errors reach opencode.
      }
    },
  };
};
