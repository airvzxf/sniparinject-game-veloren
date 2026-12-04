//! The terrain that the server sent, and the way through it.
//!
//! The bot finds its way like the creatures of the game: with their code.

use common::{
    comp::Body,
    path::{Chaser, TraversalConfig},
    resources::Time,
    terrain::{Block, TerrainChunk, TerrainGrid},
    vol::{BaseVol, ReadVol, WriteVol},
};
use common_net::msg::ServerGeneral;
use std::{collections::HashMap, time::Instant};
use vek::{Vec2, Vec3};

/// The game forgets the chunks that are 2 farther than its view distance, and
/// asks for them again. The bot keeps a few more, or it would have holes.
const MARGIN: u32 = 4;

/// The ground is this much higher when the walker has to jump.
const HIGH: f32 = 1.5;

/// A creature with this many free blocks below is in the air.
const HOVER: i32 = 4;

#[derive(Default)]
pub struct Terrain {
    chunks: HashMap<Vec2<i32>, TerrainChunk>,
}

/// Who walks.
#[derive(Clone, Copy)]
pub struct Walker {
    pub position: Vec3<f32>,
    pub velocity: Vec3<f32>,
    pub body: Body,
}

/// The way to a place, while the walker follows it.
pub struct Way {
    chaser: Chaser,
    start: Instant,
}

/// Where to move now.
pub struct Step {
    pub direction: Vec2<f32>,
    pub up: f32,
    pub jump: bool,
}

impl Terrain {
    /// # Errors
    ///
    /// When the terrain of the message is not readable.
    pub fn learn(&mut self, message: &ServerGeneral) -> Result<(), String> {
        match message {
            ServerGeneral::TerrainChunkUpdate {
                key,
                chunk: Ok(chunk),
            } => {
                let chunk = chunk.to_chunk().ok_or("cannot read a chunk")?;
                self.chunks.insert(*key, chunk);
            }
            ServerGeneral::TerrainBlockUpdates(blocks) => {
                let blocks = blocks.decompress().ok_or("cannot read the new blocks")?;
                for (position, block) in blocks {
                    if let Some(chunk) = self.chunks.get_mut(&TerrainGrid::chunk_key(position)) {
                        // A block out of the chunk does not change the way.
                        let _ = chunk.set(TerrainGrid::chunk_offs(position), block);
                    }
                }
            }
            _ => {}
        }
        Ok(())
    }

    /// Forget the chunks that the game forgot too.
    pub fn forget(&mut self, position: Vec3<f32>, view_distance: u32) {
        let here = TerrainGrid::chunk_key(block(position));
        let far = i64::from(view_distance + MARGIN).pow(2);
        self.chunks
            .retain(|key, _| (*key - here).as_::<i64>().magnitude_squared() <= far);
    }

    /// If there is nothing to stand or swim on just below.
    #[must_use]
    pub fn in_the_air(&self, position: Vec3<f32>) -> bool {
        (0..HOVER).all(|down| {
            self.get(block(position) - Vec3::unit_z() * down)
                .is_ok_and(|block| !block.is_solid() && !block.is_liquid())
        })
    }

    /// The next step to the goal. None when it is there or still thinks.
    pub fn step(
        &self,
        way: &mut Way,
        walker: Walker,
        goal: Vec3<f32>,
        now: Instant,
    ) -> Option<Step> {
        let Walker {
            position,
            velocity,
            body,
        } = walker;
        let config = TraversalConfig {
            node_tolerance: 1.5,
            slow_factor: 1.0 - 1.0 / (1.0 + body.base_accel() * 0.01),
            on_ground: true,
            in_liquid: self
                .get(block(position))
                .is_ok_and(|block| block.is_liquid()),
            min_tgt_dist: 0.25,
            moving_body: Some(body),
            vectored_propulsion: body.vectored_propulsion(),
            is_target_loaded: self
                .chunks
                .contains_key(&TerrainGrid::chunk_key(block(goal))),
        };
        let time = Time((now - way.start).as_secs_f64());
        let (bearing, speed, stuck) = way
            .chaser
            .chase(self, position, velocity, goal, config, &time)?;
        Some(Step {
            direction: bearing.xy().try_normalized().unwrap_or_default() * speed,
            up: bearing.z,
            jump: stuck || bearing.z > HIGH,
        })
    }
}

impl BaseVol for Terrain {
    type Error = ();
    type Vox = Block;
}

impl ReadVol for Terrain {
    fn get(&self, position: Vec3<i32>) -> Result<&Block, ()> {
        let chunk = self
            .chunks
            .get(&TerrainGrid::chunk_key(position))
            .ok_or(())?;
        chunk.get(TerrainGrid::chunk_offs(position)).map_err(|_| ())
    }
}

impl Way {
    #[must_use]
    pub fn new(start: Instant) -> Self {
        Self {
            chaser: Chaser::default(),
            start,
        }
    }
}

fn block(position: Vec3<f32>) -> Vec3<i32> {
    position.map(f32::floor).as_()
}
