import { QueryClient } from "@tanstack/react-query";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { Realtime } from "./realtime";

class FakeSocket {
  static OPEN = 1;
  static last: FakeSocket;
  readyState = 0;
  sent: unknown[] = [];
  onopen: (() => void) | null = null;
  onmessage: ((e: { data: string }) => void) | null = null;
  onclose: (() => void) | null = null;
  constructor() {
    FakeSocket.last = this;
  }
  send(text: string) {
    this.sent.push(JSON.parse(text));
  }
  close() {}
  open() {
    this.readyState = FakeSocket.OPEN;
    this.onopen?.();
  }
  receive(msg: unknown) {
    this.onmessage?.({ data: JSON.stringify(msg) });
  }
}

describe("Realtime.listen", () => {
  beforeEach(() => {
    vi.stubGlobal("WebSocket", FakeSocket);
    vi.stubGlobal("window", { location: { protocol: "http:", host: "desk.test" } });
  });
  afterEach(() => vi.unstubAllGlobals());

  it("listens once per topic, again after reconnecting, and stops with the last listener", () => {
    const rt = new Realtime(new QueryClient());
    const heard: unknown[] = [];
    const stopA = rt.listen("plugin:shop:stock", (p) => heard.push(["a", p]));
    const stopB = rt.listen("plugin:shop:stock", (p) => heard.push(["b", p]));
    rt.start();
    const ws = FakeSocket.last;
    ws.open();
    expect(ws.sent).toEqual([{ event: "listen", data: { topic: "plugin:shop:stock" } }]);

    ws.receive({ event: "plugin_event", data: { topic: "plugin:shop:stock", payload: { left: 3 } } });
    ws.receive({ event: "plugin_event", data: { topic: "plugin:shop:orders", payload: 1 } });
    expect(heard).toEqual([["a", { left: 3 }], ["b", { left: 3 }]]);

    vi.useFakeTimers();
    ws.onclose?.();
    vi.advanceTimersByTime(1000);
    const again = FakeSocket.last;
    expect(again).not.toBe(ws);
    again.open();
    expect(again.sent).toEqual([{ event: "listen", data: { topic: "plugin:shop:stock" } }]);
    vi.useRealTimers();

    stopA();
    expect(again.sent).toHaveLength(1);
    stopB();
    expect(again.sent.at(-1)).toEqual({ event: "unlisten", data: { topic: "plugin:shop:stock" } });
    rt.stop();
  });
});
