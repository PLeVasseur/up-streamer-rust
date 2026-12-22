-- SPDX-License-Identifier: Apache-2.0
import UpStreamerCoreAllProofs

/-!
# Non-vacuity witnesses (A01)

Every obligation in `verification/obligations.json` is applied here to concrete values. The
fixture is one publish frame on one validated slot-to-slot route: `frame` (UUIDv7 created at
1000 ms, time to live 50 ms, three serialized bytes) is described by the carrier `described`, and
`fwdRoute` (built from `descriptor`) describes the spec `route`. `carrier_matches` and
`route_matches` prove those relations, so the premises of every refinement theorem are
inhabited. Each witness theorem's proof term is the obligation applied to its arguments;
`check-proofs` checks that shape in the kernel sweep.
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

/-- The spec route: slot to slot, two retained reservations, eviction of the oldest. -/
def route : Route :=
  { id := 1, source := src, ingress := .slot, egress := .slot, names := [9], maxPayload := 64,
    maxToken := 8, retries := 1, overflow := .oldest, capacity := 8, monitors := [7],
    transient := [.unavailable, .unavailable, .unavailable, .unavailable],
    eligible := [.unavailable, .unavailable, .unavailable, .unavailable] }

/-- `Unavailable` (wire number 14) repeated four times. -/
def codes : config.RetryCodes := { codes := Array.repeat 4#usize 14#u8 }

/-- The Rust descriptor of `route`. -/
def descriptor : config.RouteDescriptor :=
  { id := 1#u32, source := 5#u64, ingress := .Slot, egress := .Slot, loan_access := .Held,
    output_layout := 0#u32, representation := some 9#u64, encoding_filter := none,
    max_payload := 64#u64, max_token := 8#u64, envelope_fields := 12#u8, retention := 2#u8,
    retries := 1#u8, transient := codes, eligible := codes, overflow := .Oldest,
    capacity := 8#u32, monitors := Array.make 2#usize [7#u32, 8#u32], monitor_count := 1#u8 }

/-- The validated Rust route. -/
def fwdRoute : routing.ForwardRoute := ⟨descriptor⟩

theorem route_matches : RouteMatches key fwdRoute route := by
  constructor <;> rfl

/-- Header facts of `frame`. -/
def header : carrier.CarrierHeader :=
  { source := 5#u64, id_high := 65564672#u64, ttl_ms := 50#u32, envelope := .Valid,
    fields := 6#u8, token_length := 0#u64 }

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
  high := rfl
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
def descriptor2 : config.RouteDescriptor := { descriptor with id := 2#u32, source := 6#u64 }

theorem route2_matches : RouteMatches key ⟨descriptor2⟩ route2 := by
  constructor <;> rfl

theorem descriptor_bounds : RouteBounds descriptor := by decide
theorem descriptor2_bounds : RouteBounds descriptor2 := by decide

/-- One parked reservation (ordinal 0) holding `described`, retention 2. -/
def queue1 : queue.ForwardQueue :=
  { entries := Array.make 4#usize [some ⟨0#u64, .Parked, described⟩, none, none, none],
    bound := 2#u8 }

/-- The parked ticket of ordinal 0. -/
def ticket : Ticket := { frame := frame, fuel := 1, stage := .parked, carrier := transfer route frame }

/-- Spec state with ordinal 0 parked and the reverse slot held by occurrence 3. -/
def state1 : State :=
  { next := 1, occupied := [0], owners := [0], busy := some 3,
    pending := fun i => if i = 0 then some ticket else none }

theorem queue1_owners : ownersOf queue1 = state1.owners := rfl
theorem queue1_wf : QueueWf queue1 := ⟨rfl, by decide, by decide⟩
theorem queue1_stages : StagesMatch queue1 state1 := by
  intro e he
  change e ∈ [⟨0#u64, .Parked, described⟩] at he
  simp only [List.mem_singleton] at he
  subst he; rfl

/-- Saturation-edge loss counters, unbound to any encoding filter: every bucket at zero except
the send-failure tally, which sits at `u32::MAX` (the next bump latches overflow). A premise
witness only; no reachable history is claimed for it. -/
def failedAtMax : forwarding.LossCounters :=
  { malformed := ⟨0#u32, false⟩, expired := ⟨0#u32, false⟩, clock := ⟨0#u32, false⟩,
    gated := ⟨0#u32, false⟩, unreserved := ⟨0#u32, false⟩, loan := ⟨0#u32, false⟩,
    metadata := ⟨0#u32, false⟩, encoding := ⟨0#u32, false⟩, payload := ⟨0#u32, false⟩,
    token := ⟨0#u32, false⟩, envelope := ⟨0#u32, false⟩, unauthorized := ⟨0#u32, false⟩,
    full := ⟨0#u32, false⟩, failed := ⟨4294967295#u32, false⟩, filter := none }

/-- The same counters bound to encoding filter 6. -/
def boundTo6 : forwarding.LossCounters := { failedAtMax with filter := some 6#u32 }

/-- A pass with budgets 2 and 1, one unit spent by the first route. -/
def watch : watchdog.WorkerWatchdog :=
  { primary_budget := 2#u32, secondary_budget := 1#u32, primary_spent := 1#u32,
    secondary_spent := 0#u32 }

/-- The matching spec pool. -/
def pool : Pool := { spentLeft := 1 }

/-! ## Witnesses -/

theorem CarrierBody_size_w : type_of% (CarrierBody_size_spec body frame.payload carrier_matches.body) :=
  CarrierBody_size_spec body frame.payload carrier_matches.body

theorem CarrierBody_is_present_w : type_of% (CarrierBody_is_present_spec body frame.payload carrier_matches.body) :=
  CarrierBody_is_present_spec body frame.payload carrier_matches.body

theorem OpaqueCarrier_new_w : type_of% (OpaqueCarrier_new_spec frame header body evidence (by decide)) :=
  OpaqueCarrier_new_spec frame header body evidence (by decide)

theorem OpaqueCarrier_source_w : type_of% (OpaqueCarrier_source_spec key route frame described carrier_matches) :=
  OpaqueCarrier_source_spec key route frame described carrier_matches

theorem OpaqueCarrier_body_w : type_of% (OpaqueCarrier_body_spec key route frame described carrier_matches) :=
  OpaqueCarrier_body_spec key route frame described carrier_matches

theorem OpaqueCarrier_created_ms_w : type_of% (OpaqueCarrier_created_ms_spec key route frame described carrier_matches) :=
  OpaqueCarrier_created_ms_spec key route frame described carrier_matches

theorem OpaqueCarrier_header_width_w : type_of% (OpaqueCarrier_header_width_spec key route frame described carrier_matches) :=
  OpaqueCarrier_header_width_spec key route frame described carrier_matches

theorem OpaqueCarrier_expiry_w : type_of% (OpaqueCarrier_expiry_spec key route frame described carrier_matches (some 1051#u64)) :=
  OpaqueCarrier_expiry_spec key route frame described carrier_matches (some 1051#u64)

theorem ForwardRoute_id_w : type_of% (ForwardRoute_id_spec key fwdRoute route route_matches) :=
  ForwardRoute_id_spec key fwdRoute route route_matches

theorem ForwardRoute_retries_w : type_of% (ForwardRoute_retries_spec key fwdRoute route route_matches) :=
  ForwardRoute_retries_spec key fwdRoute route route_matches

theorem ForwardRoute_reserves_w : type_of% (ForwardRoute_reserves_spec key fwdRoute route route_matches frame described carrier_matches (fun _ => rfl)) :=
  ForwardRoute_reserves_spec key fwdRoute route route_matches frame described carrier_matches (fun _ => rfl)

theorem ForwardRoute_check_body_w : type_of% (ForwardRoute_check_body_spec key fwdRoute route route_matches body frame.payload carrier_matches.body) :=
  ForwardRoute_check_body_spec key fwdRoute route route_matches body frame.payload carrier_matches.body

theorem ForwardRoute_limits_w : type_of% (ForwardRoute_limits_spec key fwdRoute route route_matches frame described carrier_matches (fun _ => rfl)) :=
  ForwardRoute_limits_spec key fwdRoute route route_matches frame described carrier_matches (fun _ => rfl)

theorem ForwardRoute_refusal_w : type_of% (ForwardRoute_refusal_spec key fwdRoute route route_matches frame described carrier_matches (fun _ => rfl) .Open (some 1000#u64)) :=
  ForwardRoute_refusal_spec key fwdRoute route route_matches frame described carrier_matches (fun _ => rfl) .Open (some 1000#u64)

theorem ForwardRoute_admit_w : type_of% (ForwardRoute_admit_spec key fwdRoute route route_matches frame described carrier_matches (fun _ => rfl) .Open (some 1000#u64)) :=
  ForwardRoute_admit_spec key fwdRoute route route_matches frame described carrier_matches (fun _ => rfl) .Open (some 1000#u64)

theorem ForwardRoute_declares_w : type_of% (ForwardRoute_declares_spec key fwdRoute route route_matches (.Tripped 0#u8 7#u32)) :=
  ForwardRoute_declares_spec key fwdRoute route route_matches (.Tripped 0#u8 7#u32)

theorem ReverseReservation_vacant_w : type_of% (ReverseReservation_vacant_spec) :=
  ReverseReservation_vacant_spec

theorem ReverseReservation_owner_w : type_of% (ReverseReservation_owner_spec ⟨some 3#u64⟩ state1 rfl) :=
  ReverseReservation_owner_spec ⟨some 3#u64⟩ state1 rfl

theorem ReverseReservation_claim_w : type_of% (ReverseReservation_claim_spec ⟨some 3#u64⟩ state1 rfl 4#u64) :=
  ReverseReservation_claim_spec ⟨some 3#u64⟩ state1 rfl 4#u64

theorem ReverseReservation_release_w : type_of% (ReverseReservation_release_spec ⟨some 3#u64⟩ state1 rfl 3#u64) :=
  ReverseReservation_release_spec ⟨some 3#u64⟩ state1 rfl 3#u64

theorem retry_disposition_w : type_of% (retry_disposition_spec key fwdRoute route route_matches 14#u8 .unavailable rfl false 1#u8) :=
  retry_disposition_spec key fwdRoute route route_matches 14#u8 .unavailable rfl false 1#u8

theorem failure_disposition_w : type_of% (failure_disposition_spec key fwdRoute route route_matches frame described carrier_matches ticket rfl 1#u8 rfl .Open (some 1000#u64) 14#u8 .unavailable rfl true) :=
  failure_disposition_spec key fwdRoute route route_matches frame described carrier_matches ticket rfl 1#u8 rfl .Open (some 1000#u64) 14#u8 .unavailable rfl true

theorem victim_cause_w : type_of% (victim_cause_spec key route frame described carrier_matches state1 0 ticket rfl rfl .Open rfl (some 1051#u64)) :=
  victim_cause_spec key route frame described carrier_matches state1 0 ticket rfl rfl .Open rfl (some 1051#u64)

theorem ForwardAttempt_plan_w : type_of% (ForwardAttempt_plan_spec key fwdRoute route route_matches body frame carrier_matches.body 0#u64 1#u32) :=
  ForwardAttempt_plan_spec key fwdRoute route route_matches body frame carrier_matches.body 0#u64 1#u32

theorem ForwardReport_failure_status_w : type_of% (ForwardReport_failure_status_spec (.Failure 14#u8) (.failure .unavailable) rfl) :=
  ForwardReport_failure_status_spec (.Failure 14#u8) (.failure .unavailable) rfl

theorem StreamerError_bucket_w : type_of% (StreamerError_bucket_spec (.RetentionFull 14#u8) (.retentionFull .unavailable) rfl) :=
  StreamerError_bucket_spec (.RetentionFull 14#u8) (.retentionFull .unavailable) rfl

theorem LossCounters_new_w : type_of% (LossCounters_new_spec (some 6#u32)) :=
  LossCounters_new_spec (some 6#u32)

theorem LossCounters_default_w : type_of% (LossCounters_default_spec) :=
  LossCounters_default_spec

theorem LossCounters_record_w : type_of% (LossCounters_record_spec failedAtMax (.GatedFailed 14#u8)) :=
  LossCounters_record_spec failedAtMax (.GatedFailed 14#u8)

/-- Counters bound to filter 6: a denial by filter 7 never inherits the count or the overflow
bit, whatever is recorded (here a denial by filter 6). -/
theorem LossCounters_foreign_filter_w :
    type_of% (LossCounters_foreign_filter boundTo6 7#u32 (by decide) (.EncodingDenied 6#u32)) :=
  LossCounters_foreign_filter boundTo6 7#u32 (by decide) (.EncodingDenied 6#u32)

/-- Two encoding denials in the domain of `boundTo6` share its cell exactly when the spec
buckets agree. -/
theorem cellOf_refines_w :
    type_of% (cellOf_refines boundTo6 (.EncodingDenied 6#u32) (.Full) (.encoding 6) .full rfl rfl
      (by decide) (by decide)) :=
  cellOf_refines boundTo6 (.EncodingDenied 6#u32) (.Full) (.encoding 6) .full rfl rfl
    (by decide) (by decide)

theorem LossCounters_count_w : type_of% (LossCounters_count_spec failedAtMax (.Failed 3#u8)) :=
  LossCounters_count_spec failedAtMax (.Failed 3#u8)

theorem LossCounters_has_overflowed_w : type_of% (LossCounters_has_overflowed_spec failedAtMax .Full) :=
  LossCounters_has_overflowed_spec failedAtMax .Full

theorem RetryCodes_new_w : type_of% (RetryCodes_new_spec (Array.make 4#usize [3#u8, 14#u8, 17#u8, 14#u8])) :=
  RetryCodes_new_spec (Array.make 4#usize [3#u8, 14#u8, 17#u8, 14#u8])

/-- Status wire number 14, `Unavailable`. -/
def unavailable : Std.U8 := 14#u8

theorem RetryCodes_contains_w : type_of% (RetryCodes_contains_spec codes unavailable) :=
  RetryCodes_contains_spec codes unavailable

theorem ForwardQueue_retention_w : type_of% (ForwardQueue_retention_spec queue1 route rfl) :=
  ForwardQueue_retention_spec queue1 route rfl

theorem ForwardQueue_len_w : type_of% (ForwardQueue_len_spec queue1 state1 queue1_owners) :=
  ForwardQueue_len_spec queue1 state1 queue1_owners

theorem ForwardQueue_is_empty_w : type_of% (ForwardQueue_is_empty_spec queue1 state1 queue1_owners) :=
  ForwardQueue_is_empty_spec queue1 state1 queue1_owners

theorem ForwardQueue_contains_w : type_of% (ForwardQueue_contains_spec queue1 state1 queue1_owners 0#u64) :=
  ForwardQueue_contains_spec queue1 state1 queue1_owners 0#u64

theorem ForwardQueue_has_room_w : type_of% (ForwardQueue_has_room_spec queue1 route state1 queue1_owners rfl 1#u64) :=
  ForwardQueue_has_room_spec queue1 route state1 queue1_owners rfl 1#u64

theorem ForwardQueue_oldest_parked_w : type_of% (ForwardQueue_oldest_parked_spec queue1 state1 queue1_owners queue1_stages) :=
  ForwardQueue_oldest_parked_spec queue1 state1 queue1_owners queue1_stages

theorem ForwardQueue_park_w : type_of% (ForwardQueue_park_spec queue1 queue1_wf route state1 queue1_owners rfl 1#u64 described) :=
  ForwardQueue_park_spec queue1 queue1_wf route state1 queue1_owners rfl 1#u64 described

theorem ForwardQueue_remove_w : type_of% (ForwardQueue_remove_spec queue1 queue1_wf state1 queue1_owners 0#u64) :=
  ForwardQueue_remove_spec queue1 queue1_wf state1 queue1_owners 0#u64

theorem ForwardQueue_mark_invoked_w : type_of% (ForwardQueue_mark_invoked_spec queue1 queue1_wf state1 queue1_owners 0#u64) :=
  ForwardQueue_mark_invoked_spec queue1 queue1_wf state1 queue1_owners 0#u64

theorem ValidatedStreamerConfig_new_w : type_of% (ValidatedStreamerConfig_new_spec key descriptor descriptor2 route route2 route_matches route2_matches (fun h => absurd h (by decide)) descriptor_bounds descriptor2_bounds) :=
  ValidatedStreamerConfig_new_spec key descriptor descriptor2 route route2 route_matches route2_matches (fun h => absurd h (by decide)) descriptor_bounds descriptor2_bounds

theorem WorkerWatchdog_new_w : type_of% (WorkerWatchdog_new_spec 2#u32 1#u32) :=
  WorkerWatchdog_new_spec 2#u32 1#u32

theorem WorkerWatchdog_is_exhausted_w : type_of% (WorkerWatchdog_is_exhausted_spec watch pool ⟨rfl, rfl⟩) :=
  WorkerWatchdog_is_exhausted_spec watch pool ⟨rfl, rfl⟩

theorem WorkerWatchdog_charge_w : type_of% (WorkerWatchdog_charge_spec route route2 watch pool ⟨rfl, rfl⟩ .Secondary { event := .drain 0 }) :=
  WorkerWatchdog_charge_spec route route2 watch pool ⟨rfl, rfl⟩ .Secondary { event := .drain 0 }

theorem WorkerWatchdog_spent_w : type_of% (WorkerWatchdog_spent_spec watch pool ⟨rfl, rfl⟩ .Primary) :=
  WorkerWatchdog_spent_spec watch pool ⟨rfl, rfl⟩ .Primary

theorem WorkerWatchdog_rearm_w : type_of% (WorkerWatchdog_rearm_spec watch state1 {}) :=
  WorkerWatchdog_rearm_spec watch state1 {}

/-! ## Kernel fixture -/

/-- Retention bound 2. -/
def two : Std.U8 := 2#u8

/-- The primary lane of `route` in `state1`: ordinal 0 parked, one forward slot held. -/
def lane1 : routing.RouteLane :=
  { route := fwdRoute, reservations := queue1, closure := none, losses := failedAtMax, next := 1#u64,
    occupied := 1#u32, debt := 0#u32,
    live := Array.make 8#usize [some 0#u64, none, none, none, none, none, none, none] }

theorem lane1_matches : LaneMatches key lane1 route state1 where
  route := route_matches
  next := rfl
  occupied := rfl
  owners := queue1_owners
  wf := queue1_wf
  bound := rfl
  gate := rfl
  fresh := by decide
  alive := fun i => by
    show i ∈ [0] ↔ _
    by_cases h : i = 0 <;> simp [state1, h]
  pendingOpen := fun i h => by
    by_cases hi : i = 0
    · subst hi; exact ⟨rfl, by decide⟩
    · simp [state1, hi] at h
  retained := by decide
  tickets := fun e he => by
    change e ∈ [⟨0#u64, .Parked, described⟩] at he
    simp only [List.mem_singleton] at he
    subst he
    exact ⟨ticket, rfl, rfl, carrier_matches⟩

/-- A one-route kernel holding `lane1`. -/
def kernel1 : routing.UStreamerKernel := { primary := lane1, secondary := none, unreserved_total := 0#u32 }

/-- A two-route deployment of `route` and `route2`. -/
def deployment : config.ValidatedStreamerConfig := { first := fwdRoute, second := some ⟨descriptor2⟩ }

/-- The Streamer-wide ghost state with no unreserved frame. -/
def streamer : Streamer := { routes := [(route, state1)] }

theorem ForwardRoute_new_w : type_of% (ForwardRoute_new_refines key descriptor route route_matches) :=
  ForwardRoute_new_refines key descriptor route route_matches

theorem ForwardQueue_new_w : type_of% (ForwardQueue_new_refines two) :=
  ForwardQueue_new_refines two

theorem ValidatedStreamerConfig_primary_w :
    type_of% (ValidatedStreamerConfig_primary_refines key deployment route route_matches) :=
  ValidatedStreamerConfig_primary_refines key deployment route route_matches

theorem ValidatedStreamerConfig_secondary_w :
    type_of% (ValidatedStreamerConfig_secondary_refines key deployment ⟨descriptor2⟩ rfl route2
      route2_matches) :=
  ValidatedStreamerConfig_secondary_refines key deployment ⟨descriptor2⟩ rfl route2 route2_matches

theorem UStreamerKernel_new_w :
    type_of% (UStreamerKernel_new_refines key deployment route route_matches (by decide)) :=
  UStreamerKernel_new_refines key deployment route route_matches (by decide)

theorem UStreamerKernel_route_for_w :
    type_of% (UStreamerKernel_route_for_refines key kernel1 route route_matches rfl frame described
      carrier_matches (fun _ => rfl)) :=
  UStreamerKernel_route_for_refines key kernel1 route route_matches rfl frame described
    carrier_matches (fun _ => rfl)

theorem UStreamerKernel_ingest_w :
    type_of% (UStreamerKernel_ingest_refines key kernel1 route state1 lane1_matches frame described
      carrier_matches (fun _ => rfl) (by decide) .Full (some 1000#u64)) :=
  UStreamerKernel_ingest_refines key kernel1 route state1 lane1_matches frame described
    carrier_matches (fun _ => rfl) (by decide) .Full (some 1000#u64)

theorem UStreamerKernel_close_w :
    type_of% (UStreamerKernel_close_refines key kernel1 route state1 lane1_matches .Disabled) :=
  UStreamerKernel_close_refines key kernel1 route state1 lane1_matches .Disabled

theorem UStreamerKernel_forwarded_w :
    type_of% (UStreamerKernel_forwarded_refines key kernel1 route state1 lane1_matches 0#u64) :=
  UStreamerKernel_forwarded_refines key kernel1 route state1 lane1_matches 0#u64

theorem UStreamerKernel_discard_w :
    type_of% (UStreamerKernel_discard_refines key kernel1 route state1 lane1_matches 0#u64 .Expired) :=
  UStreamerKernel_discard_refines key kernel1 route state1 lane1_matches 0#u64 .Expired

theorem UStreamerKernel_gate_w :
    type_of% (UStreamerKernel_gate_refines key kernel1 route state1 lane1_matches) :=
  UStreamerKernel_gate_refines key kernel1 route state1 lane1_matches

theorem UStreamerKernel_closure_w :
    type_of% (UStreamerKernel_closure_refines key kernel1 route state1 lane1_matches) :=
  UStreamerKernel_closure_refines key kernel1 route state1 lane1_matches

theorem UStreamerKernel_occupied_w :
    type_of% (UStreamerKernel_occupied_refines key kernel1 route state1 lane1_matches) :=
  UStreamerKernel_occupied_refines key kernel1 route state1 lane1_matches

theorem UStreamerKernel_retained_w :
    type_of% (UStreamerKernel_retained_refines key kernel1 route state1 lane1_matches) :=
  UStreamerKernel_retained_refines key kernel1 route state1 lane1_matches

theorem UStreamerKernel_unreserved_w :
    type_of% (UStreamerKernel_unreserved_spec kernel1 streamer rfl) :=
  UStreamerKernel_unreserved_spec kernel1 streamer rfl

/-! ## Full-queue eviction and settlement witnesses -/

/-- Two parked reservations (ordinals 0 and 1) holding `described`, retention 2: the queue is full. -/
def queue2 : queue.ForwardQueue :=
  { entries := Array.make 4#usize [some ⟨0#u64, .Parked, described⟩, some ⟨1#u64, .Parked, described⟩,
      none, none], bound := 2#u8 }

/-- Spec state with ordinals 0 and 1 parked, both holding a forward slot. -/
def state2 : State :=
  { next := 2, occupied := [1, 0], owners := [0, 1],
    pending := fun i => if i = 0 ∨ i = 1 then some ticket else none }

/-- The primary lane of `route` in `state2`. -/
def lane2 : routing.RouteLane :=
  { route := fwdRoute, reservations := queue2, closure := none, losses := failedAtMax, next := 2#u64,
    occupied := 2#u32, debt := 0#u32,
    live := Array.make 8#usize [some 0#u64, some 1#u64, none, none, none, none, none, none] }

theorem lane2_matches : LaneMatches key lane2 route state2 where
  route := route_matches
  next := rfl
  occupied := rfl
  owners := rfl
  wf := ⟨rfl, by decide, by decide⟩
  bound := rfl
  gate := rfl
  fresh := by decide
  alive := fun i => by
    show i ∈ [0, 1] ↔ _
    by_cases h0 : i = 0
    · simp [state2, h0]
    · by_cases h1 : i = 1 <;> simp [state2, h0, h1]
  pendingOpen := fun i h => by
    by_cases hi : i = 0 ∨ i = 1
    · rcases hi with rfl | rfl
      · exact ⟨rfl, by decide⟩
      · exact ⟨rfl, by decide⟩
    · simp [state2, hi] at h
  retained := by decide
  tickets := fun e he => by
    change e ∈ [⟨0#u64, .Parked, described⟩, ⟨1#u64, .Parked, described⟩] at he
    simp only [List.mem_cons, List.not_mem_nil, or_false] at he
    rcases he with rfl | rfl
    · exact ⟨ticket, rfl, rfl, carrier_matches⟩
    · exact ⟨ticket, rfl, rfl, carrier_matches⟩

/-- A one-route kernel holding the full `lane2`. -/
def kernel2 : routing.UStreamerKernel := { primary := lane2, secondary := none, unreserved_total := 0#u32 }

theorem state2_parked : state2.parked = [0, 1] := by decide

theorem lane2_not_deferred : ¬ deferred lane2 route state2 .Full := by
  unfold deferred; decide

theorem frame_admissible : refusal route state2.gate.isSome ((some 1000#u64).map (·.val)) frame = none := by
  decide

/-- The full-queue branch instantiated: ingesting `described` on a `full` sample evicts ordinal 0,
the oldest runnable reservation, exactly as `receiveCore` does, and the order becomes `[1, 2]`. -/
theorem UStreamerKernel_ingest_evicts_w :
    ∃ res k', routing.UStreamerKernel.impl.ingest kernel2 described .Full (some 1000#u64) = ok (res, k') ∧
      ∃ p vi e, vi.val = 0 ∧ res = .Evicted 1#u32 2#u64 p vi e ∧ ownersOf k'.primary.reservations = [1, 2] := by
  obtain ⟨res, k', hok, _, _, _, hnd⟩ := UStreamerKernel_ingest_refines key kernel2 route state2
    lane2_matches frame described carrier_matches (fun _ => rfl) (by decide) .Full (some 1000#u64)
  obtain ⟨_, _, _, hadm⟩ := hnd lane2_not_deferred
  obtain ⟨p, _, _, _, _, hold⟩ := hadm frame_admissible
  obtain ⟨_, hsome⟩ := hold rfl (by decide) rfl
  obtain ⟨vi, e, hvx, hres, howners, _⟩ := hsome 0 [1] state2_parked .worker {}
  obtain ⟨ho, _⟩ := receiveCore_evicts_oldest route state2 frame ((some 1000#u64).map (·.val)) .worker {}
    (by decide) frame_admissible (by decide) rfl (by decide) (by decide)
    (fun i h => (lane2_matches.pendingOpen i h).1) 0 [1] state2_parked
  exact ⟨res, k', hok, p, vi, e, hvx, hres, by rw [howners, ho]; decide⟩

/-- A duplicate settlement is refused: after ordinal 0 of `kernel1` is forwarded, forwarding it
again returns `NothingPending` and leaves the lane unchanged. -/
theorem UStreamerKernel_forwarded_duplicate_w :
    ∃ k' res k'', routing.UStreamerKernel.impl.forwarded kernel1 1#u32 0#u64 = ok (.Ok (), k') ∧
      routing.UStreamerKernel.impl.forwarded k' 1#u32 0#u64 = ok (res, k'') ∧
      res = .Err .NothingPending ∧ k''.primary = k'.primary := by
  obtain ⟨res, k', hok, hsec, hlive, _⟩ :=
    UStreamerKernel_forwarded_refines key kernel1 route state1 lane1_matches 0#u64
  obtain ⟨rfl, _, hm⟩ := hlive rfl
  have hm' := hm (transfer route frame)
  have hid : k'.primary.route.descriptor.id = 1#u32 := by
    have := hm'.route.id; exact UScalar.eq_of_val_eq this
  obtain ⟨res2, k'', hok2, _, _, hdead⟩ :=
    UStreamerKernel_forwarded_refines key k' route _ hm' 0#u64
  obtain ⟨rfl, hk⟩ := hdead (by simp [settle, state1])
  rw [hid] at hok2
  exact ⟨k', _, k'', hok, hok2, rfl, hk⟩

end UpStreamerCore.Witness
