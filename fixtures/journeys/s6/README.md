# S6: Processor change and category exception

`processor-change.json` is synthetic input for the `cur_019_1_*`, `cur_019_2_*`,
`cur_019_precedence_owner_provider_unknown`, `cur_019_alias_conflict_is_explicit`,
`cur_019_s6_journey_rebuilds_identical_meaning`, `cur_019_rule_tiers_order`,
`cur_019_equal_priority_conflict_is_explicit`,
`cur_019_bulk_preview_lists_exact_identities`,
`cur_019_owner_preserve_skips_rule_value` and `cur_019_3_*` tests in
`crates/currents-domain/tests/organization.rs`.

Account K holds three purchases. Observation O1 backs purchase L1 (96 USD on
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

Observation O6 backs purchase L6 (100 USD on 2026-11-12), whose description
matches no alias. At the end of the journey the owner splits L6 equally among
Groceries, Household and Pharmacy. Each third rounds to 33.33 USD, and the
0.01 USD remainder goes to Groceries, the lowest category ID among three
equal fractions. Every purchase moves a negative amount on account K, so each
portion and the remainder have that sign too.

The journey test replays this history twice from the same base and checks
that both replays report the same value, tier and source records for every
leg and field.

`split` gives the `cur_019_2_*` tests an exact split of L1 into Groceries
(60 USD) and Household (36 USD), and `thirds` gives L6's portions and
remainder in hundredths.

The `rules` section adds two more purchases on K for the rule tests: L3 (12
USD on 2026-11-12, described "SQ *BLUE BOTTLE") and L4 (30 USD on
2026-11-14, described "CORNER MARKET"). #132's acceptance criteria call them
L2 and L3. Dataset rule R gives "SQ *BLUE BOTTLE" the category Restaurants.
After the owner sets Coffee on L1, R version 1 changes only L3. R version 2
moves to Dining: its preview lists L1 as held by the owner and L3 as a
conflict with its adopted Restaurants, and both legs keep their values. The
rule tests use L4 for tier order, priority and equal-priority conflicts.

The `grants` section adds two purchases on K that arrive after R version 1:
L9 (18 USD on 2026-11-16) and L10 (22 USD on 2026-11-18), both described
"SQ *BLUE BOTTLE". #133's acceptance criteria call them L2 and L4. Grant G1
covers R version 1, account K, the category field and R's description. With
G1 active, the internal evaluator adopts Restaurants on both and each
assignment names R, version 1 and G1. An owner value on L10 makes it a
skipped leg. An equal-priority rival rule, a revoked G1, R at version 2, or a
grant whose accounts omit K turns both legs into proposals for the owner.

This covers aliases, the owner, rule and provider tiers, rule versions, rule
grants, source revisions on stable legs, and owner splits. It does not cover
splits by rule or the full S6 reporting journey.
