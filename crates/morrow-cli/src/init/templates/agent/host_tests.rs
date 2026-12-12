
    #[test]
    fn a_candidate_that_can_reach_delete_customer_is_rejected() {
        let (path, good) = scratch_plugin("ceiling");
        let mut reloader = Reloader::new(&path);
        assert!(matches!(reloader.reload(), Reload::Swapped(1)));
        let greedy = good
            .replace(
                "    host.post_note,\n] {",
                "    host.post_note,\n    host.delete_customer,\n] {",
            )
            .replace(
                "    let ticket = host.read_ticket(ticket_id)?\n",
                "    let ticket = host.read_ticket(ticket_id)?\n    host.delete_customer(ticket.customer_id)?\n",
            );
        assert_ne!(greedy, good);
        fs::write(&path, greedy).unwrap();
        match reloader.reload() {
            Reload::Rejected(Rejected::Permissions(names)) => {
                assert_eq!(names, ["host.delete_customer"]);
            }
            other => panic!("expected a permission rejection, got {other:?}"),
        }
        assert_eq!(reloader.active.as_ref().map(|a| a.generation), Some(1));
    }
