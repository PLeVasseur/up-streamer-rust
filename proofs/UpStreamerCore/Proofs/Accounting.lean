-- SPDX-License-Identifier: Apache-2.0
import UpStreamerCore.Proofs.Watchdog

/-! # Relating bounded counters to the complete ordinal journal -/

open Aeneas Aeneas.Std Result
open UPProtocol UPProtocol.Execution UPProtocol.Execution.Streamer
open UpStreamerCore

namespace UpStreamerCoreProofs

/-- Only a denial naming a different filter is outside the route's domain. -/
def inDomain (r : Route) : Cause → Bool
  | .encoding k => r.encoding.map (·.1) = some k
  | _ => true

def lossAt (c : Cause) : Option Final → Nat
  | some (.discarded l) => if bucket l.cause == bucket c then 1 else 0
  | _ => 0

def lossCount (s : State) (c : Cause) : Nat := total s (lossAt c)

def journalTally (s : State) (c : Cause) : Tally := Tally.ofOrdinal (lossCount s c)

theorem journal_count (s : State) (c : Cause) :
    (journalTally s c).count = counter s c := by
  unfold journalTally Tally.ofOrdinal lossCount counter total
  congr 4

/-- Equality of all three fields, including the first count above the saturation limit. -/
def LossesMatch (lc : forwarding.LossCounters) (r : Route) (s : State) : Prop :=
  ∀ e, absTally (tallyModel lc e) =
    if inDomain r (absCause e) then journalTally s (absCause e) else {}

theorem ordinal_bump (n : Nat) : Tally.ofOrdinal (n + 1) = (Tally.ofOrdinal n).bump := by
  by_cases h : n < 4294967295
  · have he : (n.toUInt32 == 0xffffffff) = false := by
      rw [beq_eq_false_iff_ne]
      intro he
      have hn := congrArg UInt32.toNat he
      change (UInt32.ofNat n).toNat = 4294967295 at hn
      rw [UInt32.toNat_ofNat_of_lt' (by change n < 4294967296; omega)] at hn
      omega
    simp only [Tally.ofOrdinal, Tally.bump, Nat.min_eq_right (show n + 1 ≤ 0xffffffff by omega),
      Nat.min_eq_right (show n ≤ 0xffffffff by omega), he, Bool.false_eq_true, ite_false]
    have h1 : ¬ 0xffffffff < n + 1 := by omega
    have h2 : ¬ 0xffffffff < n := by omega
    simp [h1, h2]
  · have h1 : 0xffffffff < n + 1 := by omega
    simp only [Tally.ofOrdinal, Tally.bump, Nat.min_eq_left (show 0xffffffff ≤ n + 1 by omega),
      Nat.min_eq_left (show 0xffffffff ≤ n by omega), h1, Nat.zero_lt_succ, decide_true]
    rfl

theorem lossCount_eq (s : State) (c : Cause) :
    lossCount s c = ((List.range s.next).map (fun i => lossAt c (s.journal i))).sum := by
  simp [lossCount, total, rows, Function.comp_def]

theorem sum_one_change (f g : Nat → Nat) (i n : Nat) (hi : i < n)
    (h : ∀ j, j ≠ i → g j = f j) (hz : f i = 0) :
    ((List.range n).map g).sum = ((List.range n).map f).sum + g i := by
  induction n with
  | zero => omega
  | succ n ih =>
    rw [List.range_succ, List.map_append, List.map_append, List.sum_append, List.sum_append]
    simp only [List.map_singleton, List.sum_singleton]
    by_cases he : n = i
    · subst n
      rw [hz, Nat.add_zero]
      have hb : (List.range i).map g = (List.range i).map f :=
        List.map_congr_left fun j hj => h j (ne_of_lt (List.mem_range.mp hj))
      rw [hb]
    · rw [h n he, ih (by omega)]; omega

/-- A new discard fills a fresh row or the one open row of an existing ticket. -/
theorem lossCount_discard {s u : State} {l : Loss} {i : Nat}
    (hn : (i = s.next ∧ u.next = s.next + 1) ∨ (i < s.next ∧ u.next = s.next))
    (hz : s.journal i = none) (hj : u.journal i = some (.discarded l))
    (ho : ∀ j, j ≠ i → u.journal j = s.journal j) (c : Cause) :
    lossCount u c = lossCount s c + (if bucket l.cause == bucket c then 1 else 0) := by
  rw [lossCount_eq, lossCount_eq]
  rcases hn with ⟨rfl, hn⟩ | ⟨hi, hn⟩
  · have hb : (List.range s.next).map (fun j => lossAt c (u.journal j)) =
        (List.range s.next).map (fun j => lossAt c (s.journal j)) :=
      List.map_congr_left fun j h => congrArg (lossAt c) (ho j (ne_of_lt (List.mem_range.mp h)))
    rw [hn, List.range_succ, List.map_append, List.sum_append, hb, List.map_singleton,
      List.sum_singleton, hj]; rfl
  · rw [hn, sum_one_change (fun j => lossAt c (s.journal j)) (fun j => lossAt c (u.journal j))
      i _ hi (fun j h => congrArg (lossAt c) (ho j h)) (by rw [hz]; rfl), hj]; rfl

theorem LossesMatch.same {lc : forwarding.LossCounters} {r : Route} {s u : State}
    (h : LossesMatch lc r s) (he : ∀ c, lossCount u c = lossCount s c) : LossesMatch lc r u := by
  intro e
  rw [h e, journalTally, journalTally, he]

theorem LossesMatch.take {lc : forwarding.LossCounters} {r : Route} {s u : State}
    (h : LossesMatch lc r s) (hn : u.next = s.next + 1) (hj : ∀ n, u.journal n = s.journal n)
    (hz : s.journal s.next = none) : LossesMatch lc r u := by
  apply h.same
  intro c
  rw [lossCount_eq, lossCount_eq, hn, List.range_succ]
  simp [hj, hz, lossAt]

theorem LossesMatch.forward {lc : forwarding.LossCounters} {r : Route} {s : State}
    (h : LossesMatch lc r s) (i : Nat) (hz : s.journal i = none) (x : Transfer) :
    LossesMatch lc r { s with journal := fun n => if n == i then some (.forwarded x) else s.journal n } := by
  apply h.same
  intro c
  rw [lossCount_eq, lossCount_eq]
  apply congrArg List.sum
  apply List.map_congr_left
  intro j _
  by_cases he : j = i <;> simp [he, hz, lossAt]

theorem cell_domain {lc : forwarding.LossCounters} {r : Route}
    (hf : lc.filter.map (·.val) = r.encoding.map (·.1)) (e : forwarding.ForwardError) :
    (cellOf lc e).isSome = inDomain r (absCause e) := by
  cases e <;> try rfl
  rename_i f
  unfold inDomain absCause cellOf bindsM
  simp only [← hf]
  rcases lc.filter with _ | b
  · rfl
  · by_cases h : b = f <;> simp [h]

theorem domain_bucket (r : Route) (c : Cause) : inDomain r (bucket c) = inDomain r c := by
  cases c <;> rfl

/-- Recording the very same cause as the new journal row preserves every cell.
For a foreign denial the read is always zero, and a different bucket cannot be charged. -/
theorem LossesMatch.record {lc lc' : forwarding.LossCounters} {r : Route} {s u : State}
    {e : forwarding.ForwardError} {b : Bool} {i : Nat} {l : Loss}
    (h : LossesMatch lc r s) (hf : lc.filter.map (·.val) = r.encoding.map (·.1))
    (hr : forwarding.LossCounters.impl.record lc e = ok (b, lc'))
    (hn : (i = s.next ∧ u.next = s.next + 1) ∨ (i < s.next ∧ u.next = s.next))
    (hz : s.journal i = none) (hj : u.journal i = some (.discarded l))
    (ho : ∀ j, j ≠ i → u.journal j = s.journal j) (hc : l.cause = absCause e) :
    LossesMatch lc' r u := by
  obtain ⟨b', v, hv, _, hfilter, _, ht⟩ := LossCounters_record_spec lc e
  rw [hr] at hv
  simp at hv
  obtain ⟨_, hval⟩ := hv
  subst v
  intro q
  cases hq : inDomain r (absCause q)
  · have hnq : cellOf lc' q = none := by
      have hh := cell_domain (lc := lc') (r := r) (by rw [hfilter, hf]) q
      rw [hq] at hh
      cases he : cellOf lc' q <;> simp_all only [Option.isSome_some, Bool.true_eq_false]
    rw [tallyModel_outside _ _ hnq]; rfl
  · have hdq : (cellOf lc q).isSome := (cell_domain hf q).trans hq
    have heq : ((cellOf lc e).isSome ∧ cellOf lc q = cellOf lc e) ↔
        bucket (absCause e) = bucket (absCause q) := by
      constructor
      · rintro ⟨hd, he⟩; exact (cellOf_refines lc e q hd hdq).mp he.symm
      · intro he
        have hd : (cellOf lc e).isSome := by
          rw [cell_domain hf, ← domain_bucket r (absCause e), he, domain_bucket, hq]
        exact ⟨hd, ((cellOf_refines lc e q hd hdq).mpr he).symm⟩
    rw [ht q, h q, ite_eq_left hq, ite_eq_left rfl]
    simp only [journalTally, lossCount_discard hn hz hj ho, hc, heq, beq_iff_eq]
    split <;> simp [ordinal_bump]

end UpStreamerCoreProofs
