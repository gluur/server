//! Differences between two versions of the video role, one at a time, to find out which one stops a board. Only `test-video` takes these.

use board_sg2002::{EncoderNode, Trial};

use crate::sandbox::Layers;

#[derive(Debug, Clone, Copy)]
pub struct Plan {
    pub board: Trial,
    pub layers: Layers,
    /// Stop the encoder and start it again.
    pub again: bool,
}

pub const NAMES: &str = "c1, c2, d1, d2, d3, f1, f2 or f3";

pub fn plan(name: &str) -> Option<Plan> {
    use EncoderNode::{Keep, KeepToExit, Reopen};
    let (node, hold_counters, layers, again) = match name {
        // As in the card tests 1 to 3.
        "c1" => (Reopen, false, Layers::NONE, true),
        "c2" => (Reopen, true, Layers::NONE, true),
        "d1" => (Keep, true, Layers::NONE, false),
        "d2" => (Keep, true, Layers::NONE, true),
        "d3" => (KeepToExit, true, Layers::NONE, true),
        "f1" => (
            Keep,
            true,
            Layers {
                user: true,
                ..Layers::NONE
            },
            true,
        ),
        "f2" => (
            Keep,
            true,
            Layers {
                filter: false,
                ..Layers::ALL
            },
            true,
        ),
        // Everything, as the server does it.
        "f3" => (Keep, true, Layers::ALL, true),
        _ => return None,
    };
    Some(Plan {
        board: Trial {
            node,
            hold_counters,
        },
        layers,
        again,
    })
}
