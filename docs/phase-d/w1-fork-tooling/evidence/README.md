# E2E evidence — passing run 2026-12-01 (`scripts/fork-testnet.sh`)

- Source chain `6001401926297059568` (local-only): 4 nodes finalized to
  height 6, root
  `4f759b3604ec162b3ba2ba81df8e03bc3a83b93c68fcd5fae228f328f888b169`.
- `snapshot.txt`: export at finalized height 5 from stopped node src0,
  state root
  `4f759b3604ec162b3ba2ba81df8e03bc3a83b93c68fcd5fae228f328f888b169`
  (accounts=4 validators=4 epoch=0 transition=pow; src0 balance 999900).
- `fork-genesis.txt`: fork genesis built from that snapshot, new chain
  id `6001401926297059569`; `verify-fork-genesis` PASS against the
  exported root (with and without `--snapshot`).
- Fork chain: 4 fresh nodes on the fork genesis finalized to height 3,
  all agreeing on root
  `cd57d0c857f680a3ebb19bb20c5cd727ee537310472b4910c946a8486cd13c03`;
  fork node0 balance 999900 == snapshot balance.
- Negative checks in the same run: export refused height 999 (beyond
  tip); make-fork-genesis refused the source chain id; verify rejected
  a wrong expected root.
- Reproduce: `bash scripts/fork-testnet.sh` (release binary, localhost
  ports 9633+/9743+, local-only chain ids). Note: finalization speed
  varies with VM CPU contention (other Phase D workers' release builds
  share 1.5 CPUs); one run stalled at height 4 for 138 s (rounds to
  70, competing mined proposals) and passed on re-run — see the script
  header. The full run log was in /tmp/sicash-fork-testnet-10288
  (removed after PASS; this directory keeps the two key artifacts).
