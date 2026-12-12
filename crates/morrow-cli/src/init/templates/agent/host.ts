/** The export this host calls. */
const EXPORT = "triage";

/**
 * Tools the agent may reach. `host.delete_customer` is deliberately missing: a candidate
 * script that could reach it is rejected before it loads.
 */
const CAPABILITY_CEILING: readonly string[] = [
  "host.read_ticket",
  "host.latest_order",
  "host.post_reply",
  "host.post_note",
];

/** The host side of interfaces/host.mr. A real host would call the help desk's API here. */
class Host implements bindings.HostHost {
  readTicket(id: string): bindings.MorrowResult<bindings.Ticket, string> {
    const priority = id === "T-1002" ? "Urgent" : "Normal";
    return bindings.morrowOk<bindings.Ticket>({ id, subject: "Where is my order?", priority, status: "Open", customerId: "C-7" });
  }

  latestOrder(_customerId: string): bindings.MorrowResult<string | undefined, string> {
    return bindings.morrowOk("is on its way");
  }

  postReply(reply: bindings.Reply): bindings.MorrowResult<string, string> {
    console.log(`public reply on ${reply.ticketId}: ${reply.body}`);
    return bindings.morrowOk("R-1");
  }

  postNote(note: bindings.Reply): bindings.MorrowResult<string, string> {
    console.log(`internal note on ${note.ticketId}: ${note.body}`);
    return bindings.morrowOk("N-1");
  }

  deleteCustomer(_customerId: string): bindings.MorrowResult<null, string> {
    throw new Error("this host never deletes customers");
  }
}

/** The ticket this demo triages. T-1002 is urgent; every other id is a normal ticket. */
function sampleArgs(): MorrowValue[] {
  return ["T-1001"];
}

/** Decode the agent's answer with the typed bindings. */
function describe(done: Done): string {
  const result = bindings.decodeTriageReturn(done);
  return result.ok ? result.value : `the agent gave up: ${result.error}`;
}
