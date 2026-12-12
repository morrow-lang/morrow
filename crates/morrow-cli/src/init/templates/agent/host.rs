/// The export this host calls.
const EXPORT: &str = "triage";

/// Tools the agent may reach. `delete_customer` is deliberately missing: a candidate script
/// that could reach it is rejected before it loads.
const CAPABILITY_CEILING: &[bindings::Capability] = &[
    bindings::Capability::ReadTicket,
    bindings::Capability::LatestOrder,
    bindings::Capability::PostReply,
    bindings::Capability::PostNote,
];

/// The host side of `interfaces/host.mr`. A real host would call the help desk's API here.
struct Host;

impl bindings::Externs for Host {
    fn read_ticket(
        &mut self,
        _ctx: &mut morrow::HostCtx<'_>,
        id: String,
    ) -> Result<Result<bindings::Ticket, String>, morrow::HostError> {
        let priority = if id == "T-1002" {
            bindings::Priority::Urgent
        } else {
            bindings::Priority::Normal
        };
        Ok(Ok(bindings::Ticket {
            id,
            subject: "Where is my order?".to_owned(),
            priority,
            status: bindings::Status::Open,
            customer_id: "C-7".to_owned(),
        }))
    }

    fn latest_order(
        &mut self,
        _ctx: &mut morrow::HostCtx<'_>,
        _customer_id: String,
    ) -> Result<Result<Option<String>, String>, morrow::HostError> {
        Ok(Ok(Some("is on its way".to_owned())))
    }

    fn post_reply(
        &mut self,
        _ctx: &mut morrow::HostCtx<'_>,
        reply: bindings::Reply,
    ) -> Result<Result<String, String>, morrow::HostError> {
        println!("public reply on {}: {}", reply.ticket_id, reply.body);
        Ok(Ok("R-1".to_owned()))
    }

    fn post_note(
        &mut self,
        _ctx: &mut morrow::HostCtx<'_>,
        note: bindings::Reply,
    ) -> Result<Result<String, String>, morrow::HostError> {
        println!("internal note on {}: {}", note.ticket_id, note.body);
        Ok(Ok("N-1".to_owned()))
    }

    fn delete_customer(
        &mut self,
        _ctx: &mut morrow::HostCtx<'_>,
        _customer_id: String,
    ) -> Result<Result<(), String>, morrow::HostError> {
        Err(morrow::HostError::new("this host never deletes customers"))
    }
}

/// The ticket this demo triages. `T-1002` is urgent; every other id is a normal ticket.
fn sample_request() -> Result<Vec<HostValue>, morrow::ValueConversionError> {
    Ok(vec![morrow::IntoValue::into_value("T-1001".to_owned())?])
}

/// Decode the agent's answer with the typed bindings.
fn describe(value: &HostValue) -> Result<String, morrow::ValueConversionError> {
    Ok(match bindings::decode_triage_return(value)? {
        Ok(done) => done,
        Err(err) => format!("the agent gave up: {err}"),
    })
}
