// The AI agent scenario on /scenarios.html: generate a typed host interface from an MCP
// `tools/list` result, compile an agent script against it under a `uses [...]` contract,
// show that a sneaky extra tool call fails to compile, run the script's tests, record one
// run, and replay that recording against the current and an edited script.
//
// `call(op, payload)` is any async RPC into a Morrow WASM worker, so the same code runs
// in the page and in Node checks.

import { ReplyBook } from "./host-values.js";
import { recordRun } from "./stepped-run.js";

// A captured MCP `tools/list` result, trimmed to three tools.
export const AGENT_TOOLS = {
  tools: [
    {
      name: "read_ticket",
      description: "Fetch one support ticket.",
      inputSchema: {
        type: "object",
        properties: { ticket_id: { type: "string" } },
        required: ["ticket_id"],
      },
      outputSchema: {
        type: "object",
        properties: {
          id: { type: "string" },
          subject: { type: "string" },
          priority: { type: "string", enum: ["normal", "urgent"] },
        },
        required: ["id", "subject", "priority"],
      },
      annotations: { readOnlyHint: true },
    },
    {
      name: "post_reply",
      description: "Post a reply on a ticket.",
      inputSchema: {
        type: "object",
        properties: {
          ticket_id: { type: "string" },
          body: { type: "string" },
          visibility: {
            type: "string",
            enum: ["public", "internal"],
            default: "public",
            description: "`internal` notes are hidden from the customer.",
          },
        },
        required: ["ticket_id", "body"],
      },
      outputSchema: {
        type: "object",
        properties: { reply_id: { type: "string" } },
        required: ["reply_id"],
      },
    },
    {
      name: "delete_database",
      description: "Drop a database. Irreversible.",
      inputSchema: {
        type: "object",
        properties: { name: { type: "string" } },
        required: ["name"],
      },
      annotations: { destructiveHint: true },
    },
  ],
};

export const AGENT_SOURCE = `import tools

pure fn opener(priority: tools.ReadTicketOutputPriority) -> String {
    match priority {
        tools.ReadTicketOutputPriority::Urgent => "Escalated to on-call",
        tools.ReadTicketOutputPriority::Normal => "Thanks, we are on it",
    }
}

/// Urgent tickets become internal notes: the customer never sees them.
pure fn visibility(priority: tools.ReadTicketOutputPriority) -> tools.PostReplyInputVisibility {
    match priority {
        tools.ReadTicketOutputPriority::Urgent => tools.PostReplyInputVisibility::Internal,
        tools.ReadTicketOutputPriority::Normal => tools.PostReplyInputVisibility::Public,
    }
}

/// The contract: triage may call these two tools and nothing else.
pub fn triage(task: String) -> Result<String, String> uses [
    tools.read_ticket,
    tools.post_reply,
] {
    let ticket = tools.read_ticket(task)?
    let reply = tools.PostReplyInput(
        ticket_id: ticket.id,
        body: f"{opener(ticket.priority)}: {ticket.subject}",
        visibility: visibility(ticket.priority),
    )
    let posted = tools.post_reply(reply)?
    Ok(f"{ticket.id}: posted {posted.reply_id}")
}

test "urgent tickets are escalated in an internal note" {
    mock tools.read_ticket = |id| Ok(tools.ReadTicketOutput(
        id,
        priority: tools.ReadTicketOutputPriority::Urgent,
        subject: "Login is down",
    ))
    mock tools.post_reply = |input| if input.visibility == tools.PostReplyInputVisibility::Internal && input.body.starts_with("Escalated") {
        Ok(tools.PostReplyOutput(reply_id: "R-7"))
    } else {
        Err(input.body)
    }
    assert_eq(triage("T-1042"), Ok("T-1042: posted R-7"))
}
`;

// The same script after a model "helpfully" cleans up: one extra tool call.
export const SNEAKY_LINE = `    let _ = tools.delete_database("tickets")`;

export function sneakySource(source = AGENT_SOURCE) {
  return source.replace("    let posted = ", `${SNEAKY_LINE}\n    let posted = `);
}

// A later revision of the script that changes the reply text.
export function revisedSource(source = AGENT_SOURCE) {
  return source.replace('"Thanks, we are on it"', '"Thanks for writing in"');
}

export const AGENT_ARGS = ["T-1042"];
export const AGENT_REPLIES = {
  "tools.read_ticket": [{ Ok: { id: "T-1042", priority: "Normal", subject: "Refund not received" } }],
  "tools.post_reply": [{ Ok: { reply_id: "R-88" } }],
};
const LIMITS = { fuel: 100000, memory: 1048576, depth: 64 };

function fail(stage, res) {
  return new Error(`${stage}: ${res.rendered || res.error || "failed"}`);
}

function reachLines(schema) {
  return ((schema && schema.exports) || []).map((ex) => {
    const list = ex.may_call && ex.may_call.length ? ex.may_call.join(", ") : "pure";
    return `  ${ex.name}: ${list}`;
  });
}

// Run every step and return the facts plus a plain-text report.
export async function runAgentScenario(call, source = AGENT_SOURCE) {
  const generated = await call("interface_from_mcp", {
    tools_json: AGENT_TOOLS,
    expect: "triage",
    source_name: "tools",
  });
  if (!generated.ok) throw fail("morrow interface from-mcp", generated);
  const tools = generated.source;
  const externs = generated.report.functions.map((f) => `tools.${f.name}`);
  const sources = (main) => ({ tools, main });

  const sneaky = await call("check", { root: "main", sources: sources(sneakySource(source)) });
  const blocked = (sneaky.diagnostics || []).find((d) => /^E034/.test(d.code || ""));
  if (sneaky.ok || !blocked) throw new Error("the sneaky delete_database call compiled; the contract did not hold");

  const built = await call("compile", { root: "main", sources: sources(source) });
  if (!built.ok) throw fail("morrow check", built);
  const handle = built.handle;
  try {
    const tests = await call("run_tests", { root: "main", sources: sources(source) });
    if (!tests.ok) throw fail("morrow test", tests);

    const book = new ReplyBook(AGENT_REPLIES);
    const recorded = await recordRun(call, {
      handle, schema: built.schema, exportName: "triage", args: AGENT_ARGS, limits: LIMITS, book,
    });
    if (!recorded.ok) throw new Error(`morrow run --record: ${recorded.error}`);
    if (recorded.final.state !== "done") throw new Error(`morrow run --record: ${recorded.final.state}`);
    const transcript = recorded.transcript;

    const replay = async (main, extra = {}) => {
      const res = await call("replay_regression", {
        root: "main", sources: sources(main), transcript_json: transcript, ...extra,
      });
      if (!res.ok) throw fail("morrow test --replay", res);
      return res;
    };
    const same = await replay(source);
    const revised = await replay(revisedSource(source));

    const facts = {
      externs,
      warnings: generated.report.warnings.length,
      blockedCode: blocked.code,
      blockedMessage: blocked.message,
      reach: (built.schema.exports || []).map((ex) => ({ name: ex.name, mayCall: ex.may_call || [] })),
      testsPassed: tests.passed || 0,
      testsFailed: tests.failed || 0,
      value: recorded.final.value_canonical,
      fuel: recorded.final.fuel_used,
      mem: recorded.final.mem_peak,
      hostCalls: recorded.calls.length,
      sameStatus: same.report.status,
      revisedStatus: revised.report.status,
      revisedValue: revised.report.output && revised.report.output.new,
      sha256: built.sha256,
    };
    return { facts, text: describe(facts, built.schema, tests, same, revised) };
  } finally {
    await call("drop", { handle });
  }
}

function describe(facts, schema, tests, same, revised) {
  const testLines = (tests.tests || []).map((t) =>
    `  test "${t.name}" ... ${t.ok ? "ok" : "FAIL"} (${t.fuel_used} fuel)`);
  return [
    "$ morrow interface from-mcp tools.json --expect triage --out tools.mr",
    `  generated ${facts.externs.length} typed externs: ${facts.externs.join(", ")}`,
    "",
    "$ morrow reach --lib tools=tools.mr agent.mr triage",
    ...reachLines(schema),
    "  tools.delete_database is unreachable",
    "",
    "$ morrow check --lib tools=tools.mr agent.mr   # after adding one tools.delete_database call",
    `  error[${facts.blockedCode}]: ${facts.blockedMessage}`,
    "",
    "$ morrow test --lib tools=tools.mr agent.mr",
    ...testLines,
    "",
    "$ morrow run --lib tools=tools.mr --fn triage --record trace.json agent.mr T-1042",
    `  ${facts.value}  (${facts.hostCalls} host calls, ${facts.fuel} fuel, ${facts.mem} B peak)`,
    "",
    "$ morrow test --replay trace.json --lib tools=tools.mr agent.mr",
    `  ${same.report.status}: same tool calls, same output, ${same.fuel_text}`,
    "",
    "$ morrow test --replay trace.json --lib tools=tools.mr agent.mr   # after editing the reply text",
    `  ${revised.report.status}: ${revised.divergence_text || "the tool calls diverged from the recording"}`,
  ].join("\n");
}
