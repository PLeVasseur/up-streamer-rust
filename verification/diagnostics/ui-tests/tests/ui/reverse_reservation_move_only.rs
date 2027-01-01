// SPDX-License-Identifier: Apache-2.0
use up_streamer_core::ReverseReservation;

fn assert_clone<T: Clone>() {}
fn assert_copy<T: Copy>() {}

fn use_after_move(reverse: ReverseReservation) {
    let moved = reverse;
    let _again = reverse;
    let _ = moved;
}

fn clone_method_rejected() {
    let mut reverse = ReverseReservation::vacant();
    let _ = reverse.claim(1);
    let _dup = reverse.clone();
}

fn main() {
    assert_clone::<ReverseReservation>();
    assert_copy::<ReverseReservation>();
    use_after_move(ReverseReservation::vacant());
    clone_method_rejected();
}
