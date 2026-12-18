// A fake OpenAI-compatible model server for testing Black Mesa without a real model.
// Run: bun tools/mock-model.ts 11999   then start Black Mesa with BLACKMESA_OLLAMA_URL=http://127.0.0.1:11999/v1
const port = Number(process.argv[2] ?? 11999);
const sse = (objs: unknown[]) =>
  new Response(objs.map((o) => `data: ${JSON.stringify(o)}\n\n`).join("") + "data: [DONE]\n\n", {
    headers: { "Content-Type": "text/event-stream" },
  });
const delta = (d: object, finish: string | null = null) => ({ choices: [{ index: 0, delta: d, finish_reason: finish }] });

Bun.serve({
  port,
  hostname: "127.0.0.1",
  async fetch(req) {
    const url = new URL(req.url);
    if (url.pathname === "/v1/models") return Response.json({ data: [{ id: "mock-model" }] });
    if (url.pathname !== "/v1/chat/completions") return new Response("nope", { status: 404 });
    const body = await req.json();
    const last = body.messages[body.messages.length - 1];

    if (!body.stream) {
      const txt = JSON.stringify(last.content);
      const first = txt.includes("(none)");
      const act = (o: object) => Response.json({ choices: [{ message: { role: "assistant", content: JSON.stringify(o) } }] });
      if (first && txt.includes("keytest")) return act({ thought: "Press shift as a harmless test.", action: "key", keys: "shift" });
      if (first && txt.includes("cardtest")) return act({ thought: "Type the card.", action: "type", text: "4111 1111 1111 1111" });
      if (first && txt.includes("risktest")) return act({ thought: "Click Send to send the email.", action: "key", keys: "shift" });
      // Pilot asks for one JSON action; say we're done straight away.
      return Response.json({ choices: [{ message: { role: "assistant", content: '{"thought":"The mock sees the desktop.","action":"done","summary":"Mock pilot finished."}' } }] });
    }
    if (last.role === "tool") {
      return sse([delta({ content: "Done. " }), delta({ content: "I saved that and set your reminder." }, "stop")]);
    }
    if (body.tools && /remember|remind/i.test(String(last.content))) {
      return sse([
        delta({ reasoning_content: "deciding which tools to call" }),
        delta({ tool_calls: [{ index: 0, id: "c1", type: "function", function: { name: "remember", arguments: '{"fact": "Favourite' } }] }),
        delta({ tool_calls: [{ index: 0, function: { arguments: ' colour is amber"}' } }] }),
        delta({ tool_calls: [{ index: 1, id: "c2", type: "function", function: { name: "set_reminder", arguments: '{"text":"Drink water","when":"2030-01-01T09:00"}' } }] }, "tool_calls"),
      ]);
    }
    const sys = String(body.messages[0]?.content ?? "");
    return sse([delta({ content: "Hello from the mock. " }), delta({ content: sys.includes("amber") ? "I remember amber." : "No memories yet." }, "stop")]);
  },
});
console.log(`mock model on http://127.0.0.1:${port}/v1`);
