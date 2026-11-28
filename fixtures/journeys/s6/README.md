# S6: Processor change and category exception

`processor-change.json` is synthetic input for the `cur_019_1_*`,
`cur_019_precedence_owner_provider_unknown`, `cur_019_alias_conflict_is_explicit`,
`cur_019_s6_journey_rebuilds_identical_meaning`, `cur_019_rule_tiers_order`,
`cur_019_equal_priority_conflict_is_explicit` and
`cur_019_bulk_preview_lists_exact_identities` tests in
`crates/currents-domain/tests/cur_019.rs`.

Account K holds two purchases. Observation O1 backs purchase L1 (96 USD on
2026-11-03) and reports the description "SQ *BLUE BOTTLE" and the category
"Restaurants". Observation O2 backs purchase L2 (40 USD on 2026-11-10) and
reports the description "BLUE BOTTLE COFFEE 0412" and no category.

The owner defines party Blue Bottle with alias A1 for O1's description. The
processor then changes, so the owner adds alias A2 for O2's description, and
both legs report Blue Bottle without any change to O1 or O2. The owner sets
L1's category to Coffee. A source revision of O1 then reports the category
"Dining": L1 keeps Coffee from the owner, and its provider proposal reads
"Dining". When the owner clears the value, L1 reports "Dining" from the
provider.

The journey test replays this history twice from the same base and checks
that both replays report the same value, tier and source records for every
leg and field.

The `rules` section adds two more purchases on K: L3 (12 USD on 2026-11-12,
described "SQ *BLUE BOTTLE") and L4 (30 USD on 2026-11-14, described "CORNER
MARKET"). #132's acceptance criteria call them L2 and L3. Dataset rule R sets
Restaurants on "SQ *BLUE BOTTLE". After the owner sets Coffee on L1, R
version 1 changes only L3. R version 2 sets Dining: its preview lists L1 as
held by the owner and L3 as a conflict with its adopted Restaurants, and both
legs keep their values. The rule tests use L4 for tier order, priority and
equal-priority conflicts.

This covers aliases, the owner, rule and provider tiers, rule versions, and
source revisions on stable legs. It does not cover rule grants, reporting
splits or the full S6 reporting journey.
