// Development only (frontend/preview.html): forwards every command to the preview
// server, which runs Aureum's real commands against a throwaway demo vault.
import { mockIPC } from "@tauri-apps/api/mocks";

const SERVER = "http://127.0.0.1:1421";

mockIPC(async (cmd, args) => {
  const response = await fetch(SERVER, { method: "POST", body: JSON.stringify({ cmd, args: args ?? {} }) });
  const reply = await response.json() as { ok?: unknown; err?: unknown };
  if ("err" in reply) throw reply.err;
  return reply.ok;
}, { shouldMockEvents: true });

await import("./main");
