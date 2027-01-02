// SPDX-License-Identifier: Apache-2.0
use up_streamer_core::{
    CarrierHeader, ConversionEvidence, EgressDecoding, EnvelopeCheck, MetadataReuse, OpaqueCarrier,
};

fn main() {
    let _ = OpaqueCarrier::new;
    let _: Option<CarrierHeader> = None;
    let _: Option<EnvelopeCheck> = None;
    let _: Option<MetadataReuse> = None;
    let _: Option<EgressDecoding> = None;
    let _: Option<ConversionEvidence> = None;
}
