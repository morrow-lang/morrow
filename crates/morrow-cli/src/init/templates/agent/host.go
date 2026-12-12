// export is the export this host calls.
const export = "triage"

// capabilityCeiling lists the tools the agent may reach. host.delete_customer is
// deliberately missing: a candidate script that could reach it is rejected before it loads.
var capabilityCeiling = []string{"host.read_ticket", "host.latest_order", "host.post_reply", "host.post_note"}

// host is the host side of interfaces/host.mr. A real host would call the help desk's API
// here.
type host struct{}

func (host) ReadTicket(id string) (bindings.MorrowResult[bindings.Ticket, string], error) {
	priority := bindings.PriorityNormal
	if id == "T-1002" {
		priority = bindings.PriorityUrgent
	}
	return bindings.MorrowOk[bindings.Ticket, string](bindings.Ticket{
		Id:         id,
		Subject:    "Where is my order?",
		Priority:   priority,
		Status:     bindings.StatusOpen,
		CustomerId: "C-7",
	}), nil
}

func (host) LatestOrder(customerId string) (bindings.MorrowResult[*string, string], error) {
	status := "is on its way"
	return bindings.MorrowOk[*string, string](&status), nil
}

func (host) PostReply(reply bindings.Reply) (bindings.MorrowResult[string, string], error) {
	fmt.Printf("public reply on %s: %s\n", reply.TicketId, reply.Body)
	return bindings.MorrowOk[string, string]("R-1"), nil
}

func (host) PostNote(note bindings.Reply) (bindings.MorrowResult[string, string], error) {
	fmt.Printf("internal note on %s: %s\n", note.TicketId, note.Body)
	return bindings.MorrowOk[string, string]("N-1"), nil
}

func (host) DeleteCustomer(customerId string) (bindings.MorrowResult[bindings.MorrowUnit, string], error) {
	return bindings.MorrowResult[bindings.MorrowUnit, string]{}, errors.New("this host never deletes customers")
}

// dispatch triages ticket T-1001 through the typed bindings. T-1002 is urgent.
func dispatch(vm *morrow.VM, instance *morrow.Instance) (string, error) {
	result, _, err := bindings.Triage(vm, instance, &limits, "T-1001")
	if err != nil {
		return "", err
	}
	if result.IsErr {
		return "the agent gave up: " + result.Err, nil
	}
	return result.Ok, nil
}
