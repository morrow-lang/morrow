# The export this host calls.
EXPORT = "triage"

# Tools the agent may reach. host.delete_customer is deliberately missing: a candidate script
# that could reach it is rejected before it loads.
CAPABILITY_CEILING = ["host.read_ticket", "host.latest_order", "host.post_reply", "host.post_note"]


class Host:
    """The host side of interfaces/host.mr. A real host would call the help desk's API
    here."""

    def read_ticket(self, id: str) -> Any:
        priority = bindings.Priority.URGENT if id == "T-1002" else bindings.Priority.NORMAL
        ticket = bindings.Ticket(
            id=id,
            subject="Where is my order?",
            priority=priority,
            status=bindings.Status.OPEN,
            customer_id="C-7",
        )
        return bindings.MorrowOk(ticket)

    def latest_order(self, customer_id: str) -> Any:
        return bindings.MorrowOk("is on its way")

    def post_reply(self, reply: bindings.Reply) -> Any:
        print(f"public reply on {reply.ticket_id}: {reply.body}")
        return bindings.MorrowOk("R-1")

    def post_note(self, note: bindings.Reply) -> Any:
        print(f"internal note on {note.ticket_id}: {note.body}")
        return bindings.MorrowOk("N-1")

    def delete_customer(self, customer_id: str) -> Any:
        raise morrow.HostCallError("this host never deletes customers")


def sample_args() -> list[Any]:
    """The ticket this demo triages. T-1002 is urgent; every other id is a normal ticket."""
    return ["T-1001"]


def describe(value: Any) -> str:
    """Decode the agent's answer with the typed bindings."""
    result = bindings.decode_triage_return(value)
    if isinstance(result, bindings.MorrowOk):
        return result.value
    return f"the agent gave up: {result.error}"
