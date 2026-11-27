//! Presentation-only sections of models crossing a surface with an explicit rigid mapping.
use super::{Client, ClientEntity, remote_scene::RemoteScene};
use crate::content::content;
use glam::{DQuat, DVec3};
use rustc_hash::FxHashMap;
use weft_abi::SurfaceView;

#[derive(Clone, Copy, PartialEq)]
pub(super) struct Half {
    pub position: DVec3,
    pub rotation: DQuat,
    actor: (u32, u64),
    image_of: Option<u64>,
    origin: DVec3,
    normal: DVec3,
}
impl Half {
    pub fn map_point(self, source_feet: DVec3, point: DVec3) -> DVec3 {
        self.position + self.rotation * (point - source_feet)
    }

    /// Where this part of the model takes its light: by its middle, kept on its own side of the
    /// opening, whose two sides are lit apart.
    pub fn lit_at(self) -> DVec3 {
        let p = self.position + DVec3::Y * 0.5;
        p + self.normal * (0.25 - self.normal.dot(p - self.origin)).max(0.)
    }

    pub fn plane(self, eye: DVec3) -> [f32; 4] {
        self.normal
            .as_vec3()
            .extend(self.normal.dot(eye - self.origin) as f32)
            .to_array()
    }
}

#[derive(PartialEq)]
struct Crossing {
    holder: u64,
    group: u64,
    to: u32,
    across: DVec3,
    up: DVec3,
    source: Half,
    image: Half,
}
#[derive(Default)]
pub(super) struct Sections {
    crossings: FxHashMap<(u32, u64), Vec<Crossing>>,
    pub revision: u64,
}
pub(super) type Guest<'a> = (u64, &'a ClientEntity, Half);

/// What a camera adds to the drawing of actors once surfaces cut and show them: one argument,
/// so that what the renderer takes for itself and what views add do not share a line.
#[derive(Clone, Copy)]
pub(super) struct ViewActors<'a> {
    pub sections: &'a Sections,
    /// The dimension drawn, and those of another one who reach into it through a surface.
    pub dimension: u32,
    pub guests: &'a [Guest<'a>],
    /// The sun's maps of another camera, for one that reads them and casts nothing into them.
    pub sun_depth: Option<weft_render::BufferId>,
}

impl Sections {
    pub fn source(&self, dim: u32, id: u64) -> Option<Half> {
        self.crossings.get(&(dim, id))?.first().map(|c| c.source)
    }
    /// Express the actor's ordered aperture prisms in the coordinates of this draw.
    /// Every draw tests the same prisms; zero selects the untransferred remainder.
    pub fn mask(&self, half: Half, eye: DVec3, rows: &mut Vec<[f32; 4]>) -> [u32; 4] {
        let cuts = &self.crossings[&half.actor];
        let start = rows.len() as u32;
        let (mut first, mut end) = (0, 0);
        for (i, cut) in cuts.iter().enumerate() {
            let origin = half.map_point(cut.source.position, cut.source.origin);
            for vector in [cut.source.normal, cut.across, cut.up] {
                let v = half.rotation * vector;
                rows.push(v.as_vec3().extend(v.dot(eye - origin) as f32).to_array());
            }
            if half.image_of == Some(cut.group) {
                if end == 0 {
                    first = i as u32;
                }
                end = i as u32 + 1;
            }
        }
        [start, cuts.len() as u32, first, end]
    }

    pub fn guests<'a>(
        &self,
        dim: u32,
        primary: u32,
        player: u64,
        me: &'a ClientEntity,
        local: &'a FxHashMap<u64, ClientEntity>,
        scenes: &'a FxHashMap<u32, RemoteScene>,
    ) -> Vec<Guest<'a>> {
        self.crossings
            .iter()
            .flat_map(|(&(from, id), cuts)| cuts.iter().map(move |cut| (from, id, cut)))
            .filter_map(|(from, id, c)| {
                if c.to != dim || c.group != c.holder {
                    return None;
                }
                let e =
                    if from == primary { if id == player { me } else { local.get(&id)? } } else { scenes.get(&from)?.entities.get(&id)? };
                Some((id, e, c.image))
            })
            .collect()
    }
}
impl Client {
    pub(super) fn actor_sections(&self) -> Sections {
        let mut result = Sections::default();
        let c = content();
        let Some(key) = c.ids.surface_link else { return result };
        let mut collect = |dim,
                           surfaces: &FxHashMap<u64, SurfaceView>,
                           components: &FxHashMap<(u64, u32), Vec<u8>>,
                           entities: &FxHashMap<u64, ClientEntity>| {
            if surfaces.is_empty() {
                return;
            }
            let actors: Vec<_> = entities
                .iter()
                .filter(|(id, e)| **id != self.player_id && e.structure.is_none())
                .map(|(&id, e)| (id, e))
                .chain((dim == self.here.world.dim && self.joined).then_some((self.player_id, &self.me)))
                .map(|(id, e)| (id, e, self.entity_render.section_extents(id, e)))
                .collect();
            for (&holder, view) in surfaces {
                let Some(opening) = components
                    .get(&(holder, key))
                    .and_then(|bytes| crate::opening::Opening::new(c, *view, bytes, weft_abi::through::BODIES))
                else {
                    continue;
                };
                let center = DVec3::from_array(view.center);
                let r = DVec3::from_array(view.half_right);
                let u = DVec3::from_array(view.half_up);
                let cross = r.cross(u);
                let n = cross.normalize();
                // Dual basis also handles skewed apertures.
                let across = u.cross(cross) / cross.length_squared();
                let up = cross.cross(r) / cross.length_squared();
                let rotation = opening.rotation;
                for &(id, e, half) in &actors {
                    if id == holder {
                        continue;
                    }
                    let dims = e.dims();
                    let mid = (e.pos - center) + DVec3::Y * (dims.height * 0.5);
                    let distance = n.dot(mid);
                    if distance.abs() > half.dot(n.abs())
                        || mid.dot(across).abs() - half.dot(across.abs()) > 1. + 0.001 * across.length()
                        || mid.dot(up).abs() - half.dot(up.abs()) > 1. + 0.001 * up.length()
                    {
                        continue;
                    }
                    let k = (dim, id);
                    let negative = if distance.abs() < 1e-8 {
                        let previous = self.surfaces.sections.crossings.get(&k);
                        let same_plane = previous.and_then(|cuts| {
                            cuts.iter()
                                .find(|cut| cut.source.normal.dot(n).abs() > 1. - 1e-12 && n.dot(cut.source.origin - center).abs() < 1e-8)
                        });
                        same_plane.map_or_else(
                            || {
                                let movement = previous.and_then(|c| c.first()).map_or_else(
                                    || if id == self.player_id { self.player.pos - self.player.prev } else { e.target - e.pos },
                                    |cut| e.pos - cut.source.position,
                                );
                                let along = n.dot(movement);
                                if along.abs() > 1e-7 {
                                    along > 0.
                                } else {
                                    n.to_array()
                                        .into_iter()
                                        .max_by(|a, b| a.abs().total_cmp(&b.abs()))
                                        .unwrap_or(1.)
                                        < 0.
                                }
                            },
                            |cut| cut.source.normal.dot(n) < 0.,
                        )
                    } else {
                        distance < 0.
                    };
                    let normal = if negative { -n } else { n };
                    let target = opening.target;
                    result.crossings.entry(k).or_default().push(Crossing {
                        holder,
                        group: holder,
                        to: opening.dimension,
                        // The finite footprint is measured in the aperture plane. Both
                        // dual axes are perpendicular to its normal, independent of motion.
                        across,
                        up,
                        source: Half { actor: k, image_of: None, position: e.pos, rotation: DQuat::IDENTITY, origin: center, normal },
                        image: Half {
                            actor: k,
                            image_of: Some(holder),
                            position: target + rotation * (e.pos - center),
                            rotation,
                            origin: target,
                            normal: -(rotation * normal),
                        },
                    });
                }
            }
        };
        collect(self.here.world.dim, &self.surfaces.views, &self.here.entity_components, &self.here.entities);
        for (&dim, scene) in &self.surfaces.scenes {
            if dim != self.here.world.dim {
                collect(dim, &scene.surfaces, &scene.entity_components, &scene.entities);
            }
        }
        for cuts in result.crossings.values_mut() {
            cuts.sort_unstable_by_key(|cut| cut.holder);
            // A subdivided opening still has one rigid image of this actor. Keep masks
            // with the same image contiguous so one draw can select their union.
            for i in 1..cuts.len() {
                let (earlier, later) = cuts.split_at_mut(i);
                let cut = &mut later[0];
                if let Some(other) = earlier.iter().find(|p| {
                    p.to == cut.to
                        && p.image.position.distance_squared(cut.image.position) < 1e-16
                        && p.image.rotation.dot(cut.image.rotation).abs() > 1. - 1e-14
                }) {
                    cut.group = other.group;
                }
            }
            cuts.sort_unstable_by_key(|cut| (cut.group, cut.holder));
        }
        result.revision = self
            .surfaces
            .sections
            .revision
            .wrapping_add(u64::from(result.crossings != self.surfaces.sections.crossings));
        result
    }
}
