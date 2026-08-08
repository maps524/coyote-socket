// Node-side WebSocket T-Code client for end-to-end input tests. Node 22 ships a
// global `WebSocket`, so no `ws` dependency is needed.
//
// The input server binds 0.0.0.0 by design (LAN clients). Before asserting axis
// values, tests MUST verify the connected-client count is exactly their own
// client (get_websocket_status) — a stray LAN client could inject T-Code
// mid-test. See input-monitor.spec / safety.spec.

export interface TcodeClient {
  send(cmd: string): void;
  close(): Promise<void>;
}

/** Open ws://127.0.0.1:<port> and resolve once connected. */
export function openTcodeClient(port: number, host = '127.0.0.1', timeoutMs = 5000): Promise<TcodeClient> {
  return new Promise((resolve, reject) => {
    const url = `ws://${host}:${port}`;
    // Global WebSocket (undici) in Node 18.x+/22.
    const ws = new WebSocket(url);
    const timer = setTimeout(() => {
      try {
        ws.close();
      } catch {
        /* ignore */
      }
      reject(new Error(`T-Code WS did not connect to ${url} within ${timeoutMs}ms`));
    }, timeoutMs);

    ws.addEventListener('open', () => {
      clearTimeout(timer);
      resolve({
        send(cmd: string) {
          // T-Code lines are newline-terminated per v0.3.
          ws.send(cmd.endsWith('\n') ? cmd : cmd + '\n');
        },
        close() {
          return new Promise<void>((res) => {
            const done = () => res();
            ws.addEventListener('close', done, { once: true });
            try {
              ws.close();
            } catch {
              done();
            }
            // Fallback in case 'close' never fires.
            setTimeout(done, 1000);
          });
        },
      });
    });

    ws.addEventListener('error', () => {
      clearTimeout(timer);
      reject(new Error(`T-Code WS error connecting to ${url}`));
    });
  });
}
