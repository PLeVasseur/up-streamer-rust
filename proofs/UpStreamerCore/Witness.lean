-- SPDX-License-Identifier: Apache-2.0
import UpStreamerCore.Proofs.Instances

/-!
# Non-vacuity witnesses (A01)

Every top-level A01 refinement theorem is applied here to concrete values. The
fixture is one publish frame on one validated slot-to-slot route: `frame` (UUIDv7 created at
1000 ms, time to live 50 ms, three serialized bytes) is described by the carrier `described`, and
`fwdRoute` (built from `descriptor`) describes the spec `route`. `carrier_matches`,
`route_matches`, `lane1_matches` and `kernel1_matches` prove those relations, so the premises of
every registered A01 refinement are inhabited. The capacities are two routes,
five forward slots, three reservations, one monitor and one filtered encoding.
-/

open Aeneas Aeneas.Std Result
open UPProtocol UPProtocol.Execution UPProtocol.Execution.Streamer
open UpStreamerCore UpStreamerCoreProofs

namespace UpStreamerCore.Witness

/-- Concrete publish topic `//veh/1/1/8001`. -/
def src : Uri := { host := "veh", service := 1, instanceId := 1, major := 1, resource := 0x8001 }

/-- A second concrete topic, `//veh/2/1/8001`, for the two-route deployment. -/
def src2 : Uri := { host := "veh", service := 2, instanceId := 1, major := 1, resource := 0x8001 }

/-- Binding key of reserved addresses: `src` is 5, every other address 6. It is exact on every
pair of addresses the fixture compares. -/
def key : Uri → Std.U64 := fun u => if u = src then 5#u64 else 6#u64

/-- UUIDv7 created at 1000 ms (version nibble 7, RFC variant). -/
def uuid : Id := { high := 65564672, low := 0x8000000000000000 }

/-- A publish frame with a 50 ms time to live and three serialized payload bytes. -/
def frame : Frame :=
  { id := uuid, kind := .publish, source := src, ttl := 50, payload := .serialized 1 [1, 2, 3] }

/-- Concrete full native identity bound to `route`. -/
def nativeId : NativeIdentity := ⟨9, 1, 8⟩

/-- Rust native identity matching `nativeId`. -/
def rustNativeId : carrier.NativeIdentity := ⟨9#u64, 1#u16, 8#u32⟩

/-- The spec route: slot to slot, two retained reservations, eviction of the oldest, filter 6. -/
def route : Route :=
  { id := 1, source := src, ingress := .slot, egress := .slot, names := [9],
    declaredNative := [nativeId], ingressNative := some nativeId, egressNative := some nativeId,
    encoding := some (6, [1]), maxPayload := 64, maxToken := 8, retries := 1, overflow := .oldest,
    capacity := 5, monitors := [7], transient := [.unavailable], eligible := [.unavailable] }

/-- The retry set `{Unavailable}`. -/
def codes : config.RetryCodes := { members := 16384#u32 }

theorem codes_match : CodesMatch codes [.unavailable] := fun c => by cases c <;> rfl

/-- Encoding filter 6, which admits encoding 1. -/
def filter6 : config.EncodingFilter 1#usize :=
  { filter := 6#u32, accepted := Array.make 1#usize [some 1#u16] }

/-- The Rust descriptor of `route`. -/
def descriptor : config.RouteDescriptor 1#usize 1#usize :=
  { id := 1#u32, source := 5#u64
    path :=
      { ingress := .Slot, egress := .Slot, ingress_native := some rustNativeId,
        egress_native := some rustNativeId, loan_access := .Held, output_layout := 0#u32 }
    payload := { declared_native := some rustNativeId, encoding_filter := some filter6 }
    limits := { max_payload := 64#u64, max_token := 8#u32, envelope_fields := 12#u8 }
    retry := { retries := 1#u8, transient := codes, eligible := codes }
    queue := { retention := 2#usize, capacity := 5#usize, overflow := .Oldest }
    monitors := Array.make 1#usize [some 7#u32] }

/-- The validated Rust route. -/
def fwdRoute : routing.ForwardRoute 1#usize 1#usize := ⟨descriptor⟩

theorem monitors_match (m : Nat) :
    route.monitors[m]? = (descriptor.monitors.val[m]?.join).map (fun x : Std.U32 => x.val) := by
  rcases m with _ | m
  · rfl
  · simp [route, descriptor]

theorem route_matches : RouteMatches key fwdRoute route where
  id := rfl
  source := rfl
  concrete := by decide
  ingress := rfl
  egress := rfl
  access := rfl
  outputLayout := rfl
  names := rfl
  declaredNative := rfl
  ingressNative := rfl
  egressNative := rfl
  encoding := rfl
  maxPayload := rfl
  maxToken := rfl
  envelopeSlots := rfl
  slots := rfl
  retries := rfl
  transient := codes_match
  eligible := codes_match
  overflow := rfl
  capacity := rfl
  monitors := monitors_match

/-- The up-core UUID of `frame`: 1000 ms, version 7, RFC variant. -/
def rustId : up_core.uuid.UUID :=
  { bytes := Array.make 16#usize [0#u8, 0#u8, 0#u8, 0#u8, 3#u8, 232#u8, 112#u8, 0#u8,
      128#u8, 0#u8, 0#u8, 0#u8, 0#u8, 0#u8, 0#u8, 0#u8] }

/-- Header facts of `frame`. -/
def header : carrier.CarrierHeader :=
  { source := 5#u64, id := rustId, ttl_ms := 50#u32, envelope := .Valid,
    fields := 6#u8, token_length := 0#u32 }

/-- Payload description of `frame`. -/
def body : carrier.CarrierBody := .Serialized 1#u16 3#u64

/-- Metadata evidence of `frame` on `route` (default semantics report every placement as a
covered-input change). -/
def evidence : carrier.MetadataEvidence :=
  { reuse := .Eligible, raw_decoding := .Exact, raw_coverage := .Changed, conversion := .Absent,
    declared_change := .Unchanged, claim := .Unclaimed, layout := 0#u32 }

/-- The carrier describing `frame`. -/
def described : carrier.OpaqueCarrier := ⟨header, body, evidence⟩

theorem carrier_matches : CarrierMatches key route frame described where
  source := rfl
  high := by decide
  low := by decide
  idValid := by decide
  ttl := rfl
  envelope := by decide
  fields := by decide
  token := rfl
  body := .serialized _ _ _ rfl
  reuse := rfl
  rawExact := by decide
  rawChanged := rfl
  conversion := .absent
  declared := rfl
  claim := rfl
  layout := rfl

/-- A second spec route on `src2`, identity 2. -/
def route2 : Route := { route with id := 2, source := src2 }

/-- The Rust descriptor of `route2`. -/
def descriptor2 : config.RouteDescriptor 1#usize 1#usize :=
  { descriptor with id := 2#u32, source := 6#u64 }

theorem route2_matches : RouteMatches key ⟨descriptor2⟩ route2 :=
  { route_matches with id := rfl, source := rfl, concrete := by decide }

/-- One parked reservation (ordinal 0) holding `described`, retention 2 of 3. -/
def queue1 : queue.ForwardQueue 3#usize :=
  { entries := Array.make 3#usize [some ⟨0#u64, .Parked, described⟩, none, none],
    held := 1#usize, bound := 2#usize }

/-- The parked ticket of ordinal 0. -/
def ticket : Ticket := { frame := frame, fuel := 1, stage := .parked, carrier := transfer route frame }

/-- The journal entry of ordinal 1, discarded as expired. -/
def expired : Loss := { route := 1, cause := .expired, counted := .worker, rpc := none }

/-- Spec state: ordinal 0 parked, ordinal 1 discarded and awaiting release, and the reverse slot
held by occurrence 3. -/
def state1 : State :=
  { next := 2, occupied := [1, 0], owners := [0], busy := some 3,
    pending := fun i => if i = 0 then some ticket else none
    journal := fun i => if i = 1 then some (.discarded expired) else none }

theorem queue1_owners : ownersOf queue1 = state1.owners := rfl
theorem queue1_wf : QueueWf queue1 := ⟨rfl, rfl, by decide, by decide⟩
theorem queue1_stages : StagesMatch queue1 state1 := by
  intro e he
  change e ∈ [⟨0#u64, .Parked, described⟩] at he
  simp only [List.mem_singleton] at he
  subst he; rfl

/-- Saturation-edge loss counters bound to filter 6: every bucket at zero except the send-failure
tally, which sits at `u32::MAX` (the next bump latches overflow). -/
def failedAtMax : forwarding.LossCounters :=
  { malformed := ⟨0#u32, false⟩, expired := ⟨0#u32, false⟩, clock := ⟨0#u32, false⟩,
    gated := ⟨0#u32, false⟩, unreserved := ⟨0#u32, false⟩, loan := ⟨0#u32, false⟩,
    metadata := ⟨0#u32, false⟩, encoding := ⟨0#u32, false⟩, payload := ⟨0#u32, false⟩,
    token := ⟨0#u32, false⟩, envelope := ⟨0#u32, false⟩, unauthorized := ⟨0#u32, false⟩,
    full := ⟨0#u32, false⟩, failed := ⟨4294967295#u32, false⟩, filter := some 6#u32 }

/-- The next hop's `Unavailable`. -/
def unavailable : up_core.status.RefusalCode := ⟨.Unavailable⟩

/-- A failed submit with one attempt left and no reservation. -/
def failedSubmit : forwarding.FailedSubmit := ⟨unavailable, false, 1#u8⟩

/-- A pass over three routes with budgets 2, 1 and 4; the first has spent one unit. -/
def watch : watchdog.WorkerWatchdog 3#usize :=
  { budgets := Array.make 3#usize [2#u32, 1#u32, 4#u32],
    spent := Array.make 3#usize [1#u32, 0#u32, 0#u32] }

/-- The spec pool of its first two shares. -/
def pool : Pool := { spentLeft := 1 }

theorem watch_wf : WatchWf watch := by unfold WatchWf; decide
theorem watch_matches : WatchMatches watch 0 1 pool := ⟨rfl, rfl⟩

/-! ## Kernel fixture -/

/-- No journal rows have been discarded. Keep the saturation fixture separate. -/
def noLosses : forwarding.LossCounters :=
  { failedAtMax with failed := ⟨0#u32, false⟩ }

/-- The lane of `route` in `state1`. -/
def lane1 : routing.RouteLane 5#usize 3#usize 1#usize 1#usize :=
  { route := fwdRoute, reservations := queue1, closure := none, losses := { noLosses with expired := ⟨1#u32, false⟩ },
    slots := ⟨Array.make 5#usize [.Discarded 1#u64, .Live 0#u64, .Vacant, .Vacant, .Vacant]⟩
    next := 2#u64, internal_fault := false }

theorem lane1_matches : LaneMatches key lane1 route state1 where
  route := route_matches
  storage := by decide
  next := rfl
  held := List.Perm.refl _
  slotsWf := by unfold SlotsWf; decide
  alive := fun i => by
    show i ∈ [0] ↔ _
    by_cases h : i = 0 <;> simp [state1, h]
  awaiting := fun i => by
    show i ∈ [1] ↔ _
    by_cases h : i = 1 <;> simp [state1, IsDiscarded, h]
  opened := fun i h => by
    by_cases hi : i = 0 <;> simp [state1, hi] at h ⊢
  known := fun i h => by
    show i < 2
    by_cases h0 : i = 0
    · omega
    · by_cases h1 : i = 1
      · omega
      · simp [state1, h0, h1] at h
  owners := queue1_owners
  wf := queue1_wf
  bound := rfl
  retained := by decide
  tickets := fun e he => by
    change e ∈ [⟨0#u64, .Parked, described⟩] at he
    simp only [List.mem_singleton] at he
    subst he
    exact ⟨ticket, rfl, rfl, carrier_matches⟩
  gate := rfl
  filter := rfl
  losses := by
    intro e
    cases e <;> try rfl
    rename_i g
    by_cases h : (6#u32 : Std.U32) = g
    · subst g; rfl
    · have hne : (6#u32 : Std.U32).val ≠ g.val := fun he => h (UScalar.eq_of_val_eq he)
      simp only [tallyModel, bindsM, lane1, noLosses, failedAtMax, h, decide_false,
        inDomain, absCause, route, Option.map_some, Option.some.injEq, Bool.false_eq_true,
        ite_false]
      have hg : g.val ≠ 6 := Ne.symm hne
      simp [hg]; rfl
  noFault := rfl


/-- Replacing only the counts, keeping the right filter, cannot satisfy the relation. -/
theorem wrong_counts_rejected :
    ¬ LaneMatches key { lane1 with losses := failedAtMax } route state1 := by
  intro h
  have he := congrArg Tally.count (h.losses .Expired)
  change (0 : UInt32) = 1 at he
  contradiction

/-- A kernel for two routes, one deployed. -/
def kernel1 : routing.UStreamerKernel 2#usize 5#usize 3#usize 1#usize 1#usize :=
  { table := ⟨Array.make 2#usize [some lane1, none]⟩, unreserved := forwarding.ZERO_TALLY }

/-- Its spec Streamer. -/
def streamer1 : Streamer := { routes := [(route, state1)] }

theorem kernel1_matches : KernelMatches key kernel1 streamer1 :=
  ⟨⟨.cons lane1_matches .nil, by simp [streamer1], by simp [streamer1]⟩,
    by simp [kernel1, streamer1, absTally, forwarding.ZERO_TALLY, Streamer.unreservedReport, Tally.ofOrdinal]⟩

/-- A deployment without routes, for two. -/
def config0 : routing.ValidatedStreamerConfig 2#usize 5#usize 3#usize 1#usize 1#usize :=
  { table := ⟨Array.make 2#usize [none, none]⟩ }

theorem config0_matches :
    TableMatches key config0.table (([] : List Route).map fun r => (r, ({} : State))) :=
  ⟨.nil, by simp, by simp⟩

theorem streamer1_routes {P : Route × State → Prop} (h : P (route, state1)) :
    ∀ x ∈ streamer1.routes, P x := by
  intro x hx
  simp only [streamer1, List.mem_singleton] at hx
  rw [hx]; exact h

theorem kernel1_next : ∀ L ∈ lanesOf kernel1.table, L.next.val ≠ 2 ^ 64 - 1 := by
  intro L hL
  change L ∈ [lane1] at hL
  simp only [List.mem_singleton] at hL
  subst hL; decide

/-! ## Witnesses -/

theorem CarrierBody_size_w :
    type_of% (CarrierBody_size_spec body frame.payload carrier_matches.body) :=
  CarrierBody_size_spec body frame.payload carrier_matches.body

theorem CarrierBody_is_present_w :
    type_of% (CarrierBody_is_present_spec body frame.payload carrier_matches.body) :=
  CarrierBody_is_present_spec body frame.payload carrier_matches.body

theorem OpaqueCarrier_new_w :
    type_of% (OpaqueCarrier_new_spec frame header body evidence (by decide) (by decide) (by decide)) :=
  OpaqueCarrier_new_spec frame header body evidence (by decide) (by decide) (by decide)

theorem OpaqueCarrier_source_w :
    type_of% (OpaqueCarrier_source_spec key route frame described carrier_matches) :=
  OpaqueCarrier_source_spec key route frame described carrier_matches

theorem OpaqueCarrier_body_w :
    type_of% (OpaqueCarrier_body_spec key route frame described carrier_matches) :=
  OpaqueCarrier_body_spec key route frame described carrier_matches

theorem OpaqueCarrier_created_ms_w :
    type_of% (OpaqueCarrier_created_ms_spec key route frame described carrier_matches) :=
  OpaqueCarrier_created_ms_spec key route frame described carrier_matches

theorem OpaqueCarrier_header_width_w :
    type_of% (OpaqueCarrier_header_width_spec key route frame described carrier_matches) :=
  OpaqueCarrier_header_width_spec key route frame described carrier_matches

theorem OpaqueCarrier_check_expiry_w :
    type_of% (OpaqueCarrier_check_expiry_spec key route frame described carrier_matches (some 1051#u64)) :=
  OpaqueCarrier_check_expiry_spec key route frame described carrier_matches (some 1051#u64)

theorem EncodingFilter_accepts_w :
    type_of% (EncodingFilter_accepts_spec key fwdRoute route route_matches filter6 rfl 1#u16) :=
  EncodingFilter_accepts_spec key fwdRoute route route_matches filter6 rfl 1#u16

theorem ForwardRoute_new_w :
    type_of% (ForwardRoute_new_refines descriptor) :=
  ForwardRoute_new_refines descriptor

theorem ForwardRoute_id_w :
    type_of% (ForwardRoute_id_spec key fwdRoute route route_matches) :=
  ForwardRoute_id_spec key fwdRoute route route_matches

theorem ForwardRoute_retries_w :
    type_of% (ForwardRoute_retries_spec key fwdRoute route route_matches) :=
  ForwardRoute_retries_spec key fwdRoute route route_matches

theorem ForwardRoute_reserves_w :
    type_of% (ForwardRoute_reserves_spec key fwdRoute route route_matches frame described carrier_matches (fun _ => rfl)) :=
  ForwardRoute_reserves_spec key fwdRoute route route_matches frame described carrier_matches (fun _ => rfl)

theorem ForwardRoute_check_body_w :
    type_of% (ForwardRoute_check_body_spec key fwdRoute route route_matches body frame.payload carrier_matches.body) :=
  ForwardRoute_check_body_spec key fwdRoute route route_matches body frame.payload carrier_matches.body

theorem ForwardRoute_check_limits_w :
    type_of% (ForwardRoute_check_limits_spec key fwdRoute route route_matches frame described carrier_matches (fun _ => rfl)) :=
  ForwardRoute_check_limits_spec key fwdRoute route route_matches frame described carrier_matches (fun _ => rfl)

theorem ForwardRoute_check_frame_w :
    type_of% (ForwardRoute_check_frame_spec key fwdRoute route route_matches frame described carrier_matches (fun _ => rfl) .Open (some 1000#u64)) :=
  ForwardRoute_check_frame_spec key fwdRoute route route_matches frame described carrier_matches (fun _ => rfl) .Open (some 1000#u64)

theorem ForwardRoute_admit_w :
    type_of% (ForwardRoute_admit_spec key fwdRoute route route_matches frame described carrier_matches (fun _ => rfl) .Open (some 1000#u64)) :=
  ForwardRoute_admit_spec key fwdRoute route route_matches frame described carrier_matches (fun _ => rfl) .Open (some 1000#u64)

theorem ForwardRoute_declares_w :
    type_of% (ForwardRoute_declares_spec key fwdRoute route route_matches (.Tripped 0#usize 7#u32)) :=
  ForwardRoute_declares_spec key fwdRoute route route_matches (.Tripped 0#usize 7#u32)

theorem ReverseReservation_vacant_w :
    type_of% (ReverseReservation_vacant_spec) :=
  ReverseReservation_vacant_spec

theorem ReverseReservation_owner_w :
    type_of% (ReverseReservation_owner_spec ⟨some 3#u64⟩ state1 rfl) :=
  ReverseReservation_owner_spec ⟨some 3#u64⟩ state1 rfl

theorem ReverseReservation_claim_w :
    type_of% (ReverseReservation_claim_spec ⟨some 3#u64⟩ state1 rfl 4#u64) :=
  ReverseReservation_claim_spec ⟨some 3#u64⟩ state1 rfl 4#u64

theorem ReverseReservation_release_w :
    type_of% (ReverseReservation_release_spec ⟨some 3#u64⟩ state1 rfl 3#u64) :=
  ReverseReservation_release_spec ⟨some 3#u64⟩ state1 rfl 3#u64

theorem RetryCodes_new_w :
    type_of% (RetryCodes_new_spec) :=
  RetryCodes_new_spec

theorem RetryCodes_including_w :
    type_of% (RetryCodes_including_spec codes [.unavailable] codes_match .Internal) :=
  RetryCodes_including_spec codes [.unavailable] codes_match .Internal

theorem RetryCodes_contains_w :
    type_of% (RetryCodes_contains_spec codes [.unavailable] codes_match .Unavailable) :=
  RetryCodes_contains_spec codes [.unavailable] codes_match .Unavailable

theorem retry_disposition_w :
    type_of% (retry_disposition_spec key fwdRoute route route_matches failedSubmit) :=
  retry_disposition_spec key fwdRoute route route_matches failedSubmit

theorem failure_disposition_w :
    type_of% (failure_disposition_spec key fwdRoute route route_matches frame described carrier_matches ticket rfl failedSubmit rfl .Open (some 1000#u64)) :=
  failure_disposition_spec key fwdRoute route route_matches frame described carrier_matches ticket rfl failedSubmit rfl .Open (some 1000#u64)

theorem victim_cause_w :
    type_of% (victim_cause_spec key route frame described carrier_matches state1 0 ticket rfl rfl .Open rfl (some 1051#u64)) :=
  victim_cause_spec key route frame described carrier_matches state1 0 ticket rfl rfl .Open rfl (some 1051#u64)

theorem ForwardAttempt_plan_w :
    type_of% (ForwardAttempt_plan_spec key fwdRoute route route_matches body frame carrier_matches.body 0#u64 1#u32) :=
  ForwardAttempt_plan_spec key fwdRoute route route_matches body frame carrier_matches.body 0#u64 1#u32

theorem ForwardReport_failure_status_w :
    type_of% (ForwardReport_failure_status_spec (.Failure unavailable) (.failure .unavailable) rfl) :=
  ForwardReport_failure_status_spec (.Failure unavailable) (.failure .unavailable) rfl

theorem ForwardReport_ack_lost_w :
    type_of% (ForwardReport_failure_status_spec .AckLost .ackLost rfl) :=
  ForwardReport_failure_status_spec .AckLost .ackLost rfl

theorem ForwardError_bucket_w :
    type_of% (ForwardError_bucket_spec (.RetentionFull unavailable)) :=
  ForwardError_bucket_spec (.RetentionFull unavailable)

theorem LossCounters_new_w :
    type_of% (LossCounters_new_spec (some 6#u32)) :=
  LossCounters_new_spec (some 6#u32)

theorem LossCounters_covers_w :
    type_of% (LossCounters_covers_refines failedAtMax route rfl (.EncodingDenied 7#u32)) :=
  LossCounters_covers_refines failedAtMax route rfl (.EncodingDenied 7#u32)

theorem LossCounters_default_w :
    type_of% (LossCounters_default_spec) :=
  LossCounters_default_spec

theorem LossCounters_record_w :
    type_of% (LossCounters_record_spec failedAtMax (.GatedFailed unavailable)) :=
  LossCounters_record_spec failedAtMax (.GatedFailed unavailable)

theorem cellOf_refines_w :
    type_of% (cellOf_refines failedAtMax (.EncodingDenied 6#u32) .Full (by decide) (by decide)) :=
  cellOf_refines failedAtMax (.EncodingDenied 6#u32) .Full (by decide) (by decide)

theorem LossCounters_foreign_filter_w :
    type_of% (LossCounters_foreign_filter failedAtMax 7#u32 (by decide) (.EncodingDenied 6#u32)) :=
  LossCounters_foreign_filter failedAtMax 7#u32 (by decide) (.EncodingDenied 6#u32)

theorem LossCounters_count_w :
    type_of% (LossCounters_count_spec failedAtMax (.Failed unavailable)) :=
  LossCounters_count_spec failedAtMax (.Failed unavailable)

theorem LossCounters_has_overflowed_w :
    type_of% (LossCounters_has_overflowed_spec failedAtMax .Full) :=
  LossCounters_has_overflowed_spec failedAtMax .Full

theorem ForwardQueue_new_w :
    type_of% (ForwardQueue_new_refines 3#usize 2#usize) :=
  ForwardQueue_new_refines 3#usize 2#usize

theorem ForwardQueue_retention_w :
    type_of% (ForwardQueue_retention_spec queue1 route rfl) :=
  ForwardQueue_retention_spec queue1 route rfl

theorem ForwardQueue_len_w :
    type_of% (ForwardQueue_len_spec queue1 queue1_wf state1 queue1_owners) :=
  ForwardQueue_len_spec queue1 queue1_wf state1 queue1_owners

theorem ForwardQueue_is_empty_w :
    type_of% (ForwardQueue_is_empty_spec queue1 queue1_wf state1 queue1_owners) :=
  ForwardQueue_is_empty_spec queue1 queue1_wf state1 queue1_owners

theorem ForwardQueue_contains_w :
    type_of% (ForwardQueue_contains_spec queue1 queue1_wf state1 queue1_owners 0#u64) :=
  ForwardQueue_contains_spec queue1 queue1_wf state1 queue1_owners 0#u64

theorem ForwardQueue_stage_w :
    type_of% (ForwardQueue_stage_refines queue1 queue1_wf state1 queue1_owners queue1_stages 0#u64) :=
  ForwardQueue_stage_refines queue1 queue1_wf state1 queue1_owners queue1_stages 0#u64

theorem queue1_tickets : ∀ e ∈ entriesOf queue1, ∃ t, state1.pending e.ordinal.val = some t ∧
    CarrierMatches key route t.frame e.frame := fun e he =>
  let ⟨t, h, _, hc⟩ := lane1_matches.tickets e he
  ⟨t, h, hc⟩

theorem ForwardQueue_carrier_w :
    type_of% (ForwardQueue_carrier_refines key route queue1 queue1_wf state1 queue1_owners
      queue1_tickets 0#u64) :=
  ForwardQueue_carrier_refines key route queue1 queue1_wf state1 queue1_owners queue1_tickets 0#u64

theorem ForwardQueue_has_room_w :
    type_of% (ForwardQueue_has_room_spec queue1 queue1_wf route state1 queue1_owners rfl 1#u64) :=
  ForwardQueue_has_room_spec queue1 queue1_wf route state1 queue1_owners rfl 1#u64

theorem ForwardQueue_oldest_parked_w :
    type_of% (ForwardQueue_oldest_parked_spec queue1 queue1_wf state1 queue1_owners queue1_stages) :=
  ForwardQueue_oldest_parked_spec queue1 queue1_wf state1 queue1_owners queue1_stages

theorem ForwardQueue_park_fresh_w :
    type_of% (ForwardQueue_park_spec queue1 queue1_wf route state1 queue1_owners rfl (by decide) 1#u64 described) :=
  ForwardQueue_park_spec queue1 queue1_wf route state1 queue1_owners rfl (by decide) 1#u64 described

theorem ForwardQueue_remove_w :
    type_of% (ForwardQueue_remove_spec queue1 queue1_wf state1 queue1_owners 0#u64) :=
  ForwardQueue_remove_spec queue1 queue1_wf state1 queue1_owners 0#u64

theorem ForwardQueue_mark_invoked_w :
    type_of% (ForwardQueue_mark_invoked_spec queue1 queue1_wf state1 queue1_owners 0#u64) :=
  ForwardQueue_mark_invoked_spec queue1 queue1_wf state1 queue1_owners 0#u64

theorem WorkerWatchdog_new_w :
    type_of% (WorkerWatchdog_new_spec watch.budgets) :=
  WorkerWatchdog_new_spec watch.budgets

theorem WorkerWatchdog_is_exhausted_w :
    type_of% (WorkerWatchdog_is_exhausted_spec route route2 watch watch_wf 0#usize 1#usize (by decide) (by decide) pool watch_matches) :=
  WorkerWatchdog_is_exhausted_spec route route2 watch watch_wf 0#usize 1#usize (by decide) (by decide) pool watch_matches

theorem WorkerWatchdog_charge_w :
    type_of% (WorkerWatchdog_charge_spec route route2 watch watch_wf 0#usize 1#usize (by decide) (by decide) (by decide) pool watch_matches false { event := .drain 0 }) :=
  WorkerWatchdog_charge_spec route route2 watch watch_wf 0#usize 1#usize (by decide) (by decide) (by decide) pool watch_matches false { event := .drain 0 }

theorem WorkerWatchdog_spent_w :
    type_of% (WorkerWatchdog_spent_spec watch 0#usize 1#usize (by decide) pool watch_matches) :=
  WorkerWatchdog_spent_spec watch 0#usize 1#usize (by decide) pool watch_matches

theorem WorkerWatchdog_rearm_w :
    type_of% (WorkerWatchdog_rearm_spec watch state1 {}) :=
  WorkerWatchdog_rearm_spec watch state1 {}

theorem RouteLane_new_w :
    type_of% (RouteLane_new_spec (S := 5#usize) (R := 3#usize) fwdRoute route route_matches) :=
  RouteLane_new_spec (S := 5#usize) (R := 3#usize) fwdRoute route route_matches

theorem ValidatedStreamerConfig_new_w :
    type_of% (ValidatedStreamerConfig_new_refines key 2#usize 5#usize 3#usize 1#usize 1#usize) :=
  ValidatedStreamerConfig_new_refines key 2#usize 5#usize 3#usize 1#usize 1#usize

theorem ValidatedStreamerConfig_add_route_w :
    type_of% (ValidatedStreamerConfig_add_route_refines config0 [] config0_matches descriptor route route_matches (fun _ h => absurd h List.not_mem_nil)) :=
  ValidatedStreamerConfig_add_route_refines config0 [] config0_matches descriptor route route_matches (fun _ h => absurd h List.not_mem_nil)

theorem ValidatedStreamerConfig_route_w :
    type_of% (ValidatedStreamerConfig_route_refines config0 [] config0_matches 1#u32) :=
  ValidatedStreamerConfig_route_refines config0 [] config0_matches 1#u32

theorem UStreamerKernel_new_w :
    type_of% (UStreamerKernel_new_refines config0 [] config0_matches) :=
  UStreamerKernel_new_refines config0 [] config0_matches

theorem UStreamerKernel_route_for_w :
    type_of% (UStreamerKernel_route_for_refines kernel1 streamer1 kernel1_matches frame described rfl (streamer1_routes (fun _ => rfl))) :=
  UStreamerKernel_route_for_refines kernel1 streamer1 kernel1_matches frame described rfl (streamer1_routes (fun _ => rfl))

theorem UStreamerKernel_ingest_w :
    type_of% (UStreamerKernel_ingest_refines kernel1 streamer1 kernel1_matches frame described rfl (streamer1_routes (fun _ => carrier_matches)) (streamer1_routes (fun _ => rfl)) kernel1_next .Full (some 1000#u64) .worker {}) :=
  UStreamerKernel_ingest_refines kernel1 streamer1 kernel1_matches frame described rfl (streamer1_routes (fun _ => carrier_matches)) (streamer1_routes (fun _ => rfl)) kernel1_next .Full (some 1000#u64) .worker {}

theorem UStreamerKernel_close_w :
    type_of% (UStreamerKernel_close_refines kernel1 streamer1 kernel1_matches 1#u32 .Disabled (some 0) {}) :=
  UStreamerKernel_close_refines kernel1 streamer1 kernel1_matches 1#u32 .Disabled (some 0) {}

theorem UStreamerKernel_forwarded_w :
    type_of% (UStreamerKernel_forwarded_refines kernel1 streamer1 kernel1_matches 1#u32 0#u64) :=
  UStreamerKernel_forwarded_refines kernel1 streamer1 kernel1_matches 1#u32 0#u64

theorem UStreamerKernel_discard_w :
    type_of% (UStreamerKernel_discard_refines kernel1 streamer1 kernel1_matches 1#u32 0#u64 .Expired {}) :=
  UStreamerKernel_discard_refines kernel1 streamer1 kernel1_matches 1#u32 0#u64 .Expired {}

theorem UStreamerKernel_release_w :
    type_of% (UStreamerKernel_release_refines kernel1 streamer1 kernel1_matches 1#u32 1#u64 (some 0) {}) :=
  UStreamerKernel_release_refines kernel1 streamer1 kernel1_matches 1#u32 1#u64 (some 0) {}

theorem UStreamerKernel_occupied_w :
    type_of% (UStreamerKernel_occupied_refines kernel1 streamer1 kernel1_matches 1#u32) :=
  UStreamerKernel_occupied_refines kernel1 streamer1 kernel1_matches 1#u32

theorem UStreamerKernel_awaiting_release_w :
    type_of% (UStreamerKernel_awaiting_release_refines kernel1 streamer1 kernel1_matches 1#u32) :=
  UStreamerKernel_awaiting_release_refines kernel1 streamer1 kernel1_matches 1#u32

theorem UStreamerKernel_gate_w :
    type_of% (UStreamerKernel_gate_refines kernel1 streamer1 kernel1_matches 1#u32) :=
  UStreamerKernel_gate_refines kernel1 streamer1 kernel1_matches 1#u32

theorem UStreamerKernel_closure_w :
    type_of% (UStreamerKernel_closure_refines kernel1 streamer1 kernel1_matches 1#u32) :=
  UStreamerKernel_closure_refines kernel1 streamer1 kernel1_matches 1#u32

theorem UStreamerKernel_losses_w :
    type_of% (UStreamerKernel_losses_refines kernel1 streamer1 kernel1_matches 1#u32) :=
  UStreamerKernel_losses_refines kernel1 streamer1 kernel1_matches 1#u32

theorem UStreamerKernel_retained_w :
    type_of% (UStreamerKernel_retained_refines kernel1 streamer1 kernel1_matches 1#u32) :=
  UStreamerKernel_retained_refines kernel1 streamer1 kernel1_matches 1#u32

theorem UStreamerKernel_unreserved_w :
    type_of% (UStreamerKernel_unreserved_refines kernel1 streamer1 kernel1_matches) :=
  UStreamerKernel_unreserved_refines kernel1 streamer1 kernel1_matches

theorem UStreamerKernel_unreserved_has_overflowed_w :
    type_of% (UStreamerKernel_unreserved_has_overflowed_refines kernel1 streamer1 kernel1_matches) :=
  UStreamerKernel_unreserved_has_overflowed_refines kernel1 streamer1 kernel1_matches

theorem UStreamerKernel_has_internal_fault_w :
    type_of% (UStreamerKernel_has_internal_fault_refines kernel1 streamer1 kernel1_matches 1#u32) :=
  UStreamerKernel_has_internal_fault_refines kernel1 streamer1 kernel1_matches 1#u32

/-! ## Release identity on the fixture -/

/-- One release on a kernel whose Streamer has the single route `route` in state `s`. -/
theorem release_step (k : routing.UStreamerKernel 2#usize 5#usize 3#usize 1#usize 1#usize) (s : State)
    (hm : KernelMatches key k { routes := [(route, s)] }) (o : Std.U64) :
    ∃ res k', routing.UStreamerKernel.impl.release k 1#u32 o = ok (res, k') ∧
      KernelMatches key k' { routes := [(route, step route s none {} (.release o.val))] } ∧
      (o.val ∈ s.occupied ∧ IsDiscarded s o.val → res = .Ok ()) ∧
      (¬ (o.val ∈ s.occupied ∧ IsDiscarded s o.val) → res = .Err .NotAwaitingRelease) := by
  obtain ⟨res, k', h, hk, hx⟩ := UStreamerKernel_release_refines k _ hm 1#u32 o none {}
  refine ⟨res, k', h, hk, ?_⟩
  rcases hx with ⟨x, hmem, _, hy⟩ | ⟨hno, _⟩
  · simp only [List.mem_singleton] at hmem
    subst hmem; exact hy
  · exact absurd rfl (hno (route, s) List.mem_cons_self)

/-- In `state1` only ordinal 1 awaits release. Releasing the live ordinal 0 is refused, ordinal 1 is
released once, and releasing it again is refused: one slot stays held, the one of the live
ordinal 0. -/
theorem UStreamerKernel_release_identity_w :
    ∃ k0 k1 k2 n,
      routing.UStreamerKernel.impl.release kernel1 1#u32 0#u64 =
        ok (.Err .NotAwaitingRelease, k0) ∧
      routing.UStreamerKernel.impl.release k0 1#u32 1#u64 = ok (.Ok (), k1) ∧
      routing.UStreamerKernel.impl.release k1 1#u32 1#u64 = ok (.Err .NotAwaitingRelease, k2) ∧
      routing.UStreamerKernel.impl.occupied k2 1#u32 = ok (.Ok n) ∧ n.val = 1 := by
  obtain ⟨r0, k0, h0, m0, _, b0⟩ := release_step kernel1 state1 kernel1_matches 0#u64
  obtain rfl := b0 (by rintro ⟨_, l, h⟩; simp [state1] at h)
  obtain ⟨r1, k1, h1, m1, a1, _⟩ := release_step k0 state1 m0 1#u64
  obtain rfl := a1 ⟨by decide, expired, rfl⟩
  obtain ⟨r2, k2, h2, m2, _, b2⟩ := release_step k1 _ m1 1#u64
  obtain rfl := b2 (by rintro ⟨h, _⟩; exact absurd h (by decide))
  rcases UStreamerKernel_occupied_refines k2 _ m2 1#u32 with ⟨n, x, hx, _, hq, hn⟩ | ⟨hno, _⟩
  · simp only [List.mem_singleton] at hx
    subst hx
    exact ⟨k0, k1, k2, n, h0, h1, h2, hq, by rw [hn]; decide⟩
  · exact absurd rfl (hno (route, _) List.mem_cons_self)

/-! ## Full-queue eviction on the fixture -/

/-- Spec state with ordinals 0 and 1 parked, both holding a forward slot: the retention of 2 is
used up. -/
def state2 : State :=
  { next := 2, occupied := [1, 0], owners := [0, 1],
    pending := fun i => if i = 0 ∨ i = 1 then some ticket else none }

/-- The lane of `route` in `state2`. -/
def lane2 : routing.RouteLane 5#usize 3#usize 1#usize 1#usize :=
  { route := fwdRoute, closure := none, losses := noLosses, next := 2#u64, internal_fault := false
    reservations := { entries := Array.make 3#usize [some ⟨0#u64, .Parked, described⟩,
        some ⟨1#u64, .Parked, described⟩, none], held := 2#usize, bound := 2#usize }
    slots := ⟨Array.make 5#usize [.Live 1#u64, .Live 0#u64, .Vacant, .Vacant, .Vacant]⟩ }

theorem lane2_matches : LaneMatches key lane2 route state2 where
  route := route_matches
  storage := by decide
  next := rfl
  held := List.Perm.refl _
  slotsWf := by unfold SlotsWf; decide
  alive := fun i => by
    show i ∈ [1, 0] ↔ _
    by_cases h0 : i = 0
    · simp [state2, h0]
    · by_cases h1 : i = 1 <;> simp [state2, h0, h1]
  awaiting := fun i => by
    show i ∈ ([] : List Nat) ↔ _
    simp [state2, IsDiscarded]
  opened := fun _ _ => rfl
  known := fun i h => by
    show i < 2
    by_cases h0 : i = 0
    · omega
    · by_cases h1 : i = 1
      · omega
      · simp [state2, h0, h1] at h
  owners := rfl
  wf := ⟨rfl, rfl, by decide, by decide⟩
  bound := rfl
  retained := by decide
  tickets := fun e he => by
    change e ∈ [⟨0#u64, .Parked, described⟩, ⟨1#u64, .Parked, described⟩] at he
    simp only [List.mem_cons, List.not_mem_nil, or_false] at he
    rcases he with rfl | rfl <;> exact ⟨ticket, rfl, rfl, carrier_matches⟩
  gate := rfl
  filter := rfl
  losses := by
    intro e
    cases e <;> try rfl
    rename_i g
    by_cases h : (6#u32 : Std.U32) = g
    · subst g; rfl
    · have hne : (6#u32 : Std.U32).val ≠ g.val := fun he => h (UScalar.eq_of_val_eq he)
      simp only [tallyModel, bindsM, lane2, noLosses, failedAtMax, h, decide_false,
        inDomain, absCause, route, Option.map_some, Option.some.injEq, Bool.false_eq_true,
        ite_false]
      have hg : g.val ≠ 6 := Ne.symm hne
      simp [hg]; rfl
  noFault := rfl


/-- At capacity, retry ordinal 0 with a conflicting zero TTL instead of the stored 50 ms. -/
def withoutDeadline : carrier.OpaqueCarrier :=
  { described with header := { header with ttl_ms := 0#u32 } }

theorem queue2_tickets : PendingCarriers key route lane2.reservations state2 := fun e he =>
  let ⟨t, h, _, hc⟩ := lane2_matches.tickets e he
  ⟨t, h, hc⟩

theorem ForwardQueue_park_w :
    type_of% (ForwardQueue_park_refines key route lane2.reservations lane2_matches.wf state2
      lane2_matches.owners rfl (by decide) queue2_tickets 0#u64 withoutDeadline ticket
      (fun _ => rfl) (fun hn => absurd (by decide) hn)) :=
  ForwardQueue_park_refines key route lane2.reservations lane2_matches.wf state2
    lane2_matches.owners rfl (by decide) queue2_tickets 0#u64 withoutDeadline ticket
    (fun _ => rfl) (fun hn => absurd (by decide) hn)

/-- The full-queue branch instantiated: ingesting `described` on a `full` sample evicts ordinal 0,
the oldest runnable reservation, and the evicted ordinal 0 can then be released, exactly like the
spec's `receiveCore` followed by `step .release`. -/
theorem RouteLane_evicts_and_releases_w :
    ∃ p vi e L1 L2, vi.val = 0 ∧
      routing.RouteLane.impl.ingest lane2 described .Full (some 1000#u64) =
        ok (.Evicted 1#u32 2#u64 p vi e, L1) ∧
      routing.RouteLane.impl.release L1 0#u64 = ok (.Ok (), L2) := by
  obtain ⟨res, L1, h1, _, hm, _, hnd⟩ := RouteLane_ingest_spec lane2_matches frame described
    carrier_matches (fun _ => rfl) .Full (some 1000#u64) {}
  have hn : ¬ deferred lane2 route state2 .Full := by unfold deferred; decide
  obtain ⟨p, _, _, _, _, hev⟩ := (hnd hn).2 (by decide)
  obtain ⟨vi, e, hv, hres, _⟩ := hev rfl (by decide) rfl 0 [1] (by decide)
  obtain ⟨r2, L2, h2, _, _, _, ha, _⟩ := RouteLane_release_spec key L1 route _
    (hm (by decide) .worker) 0#u64 none {}
  obtain ⟨rfl, _⟩ := ha ⟨by decide, _, rfl⟩
  exact ⟨p, vi, e, L1, L2, hv, by rw [h1, hres]; rfl, h2⟩

end UpStreamerCore.Witness
