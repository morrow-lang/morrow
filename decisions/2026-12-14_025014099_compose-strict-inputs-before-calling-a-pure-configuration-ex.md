+++
schema_version = 1
id = "01M9S7ADPKRP68MGFEDZN4ET5D"
title = "Compose strict inputs before calling a pure configuration export"
date = "2026-12-14"
status = "accepted"
tags = ["config", "embedding", "compatibility"]
+++

## Decision

Keep programmable profiles as typed record updates. For data files, opt into a Rust configuration API that folds ordered sparse records and tracks writes to a requested input path. Derive plans only from the completed inputs.

## Why

Updating a finished service can leave its firewall rule stale. At the time of this proposal, patches needed a wrapper for every refined scalar. Named patches can now hold refined elements, but still allocate slots for omitted fields. The host can combine sparse data before crossing the VM boundary.

## Consequences

- The compiler supplies parameter names, constant defaults, spans and exact integer bounds alongside the program. An image alone cannot recover these facts.
- Keep arbitrary predicates and contracts in metered guest code. The host controls ordering, conflict policy and dependencies.
- Strict decoding stays opt-in throughout 1.x. Switching existing calls would reject formerly ignored keys and change the meaning of omission.
- History explains input writes. It cannot infer the cause of an arbitrary output.
