use crate::{menu, tmp};
use ksp_assets::{
    scene_graph::{Camera, SceneGraph, matrix},
    unity::Scene,
};
use std::time::Instant;
use yaml_rust2::Yaml;

struct Frame {
    position: [f64; 3],
    rotation: [f64; 4],
    start: f64,
    hermite: bool,
}

pub struct Cutscene {
    camera: i64,
    frames: Vec<Frame>,
    return_at: f64,
    start: Option<Instant>,
    returned: bool,
}

impl Cutscene {
    pub fn load(
        scene: &Scene,
        graph: &SceneGraph,
        cameras: &[Camera],
    ) -> Result<Option<Self>, String> {
        let Some(path) =
            super::recovery_path("KSP_CREDITS_DATA", "ksp_credits_recovery/credits.json")
        else {
            eprintln!("Credits: no KSP_CREDITS_DATA; using static scene camera");
            return Ok(None);
        };
        Self::read(&tmp::read(&path)?, scene, graph, cameras).map(Some)
    }

    fn read(
        data: &Yaml,
        scene: &Scene,
        graph: &SceneGraph,
        cameras: &[Camera],
    ) -> Result<Self, String> {
        let script = |id: &Yaml| {
            id.as_i64()
                .and_then(|id| scene.document(id))
                .filter(|d| d.class_id == 114)
                .map(|d| &d.data["MonoBehaviour"])
        };
        let controller = script(&data["component"]).ok_or("missing CutsceneCamera")?;
        if controller["m_Script"]["guid"].as_str() != Some("daf9bab282e285eb9a15b60281bf9f21")
            || controller["m_Enabled"].as_i64() != Some(1)
        {
            return Err("Credits: mismatched camera controller".into());
        }
        let owner = controller["m_GameObject"]["fileID"]
            .as_i64()
            .ok_or("missing CutsceneCamera owner")?;
        let node = graph
            .nodes
            .iter()
            .find(|n| n.game_object_id == owner)
            .ok_or("missing camera transform")?;
        let camera = cameras
            .iter()
            .find(|c| c.transform_id == node.transform_id && c.enabled && c.active_in_hierarchy)
            .ok_or("inactive credits camera")?
            .component_id;
        let mut frames = Vec::new();
        let mut start = 0.0;
        for raw in tmp::array(data, "frames")? {
            let id = raw["transform"]
                .as_i64()
                .ok_or("missing cutscene key transform")?;
            let mut key = graph
                .nodes
                .iter()
                .find(|n| n.transform_id == id)
                .ok_or_else(|| format!("invalid cutscene transform {id}"))?;
            let position = std::array::from_fn(|i| key.world_matrix[i][3]);
            let mut rotation = key.local_rotation;
            while let Some(parent) = key.parent {
                key = graph
                    .nodes
                    .iter()
                    .find(|n| n.transform_id == parent)
                    .ok_or("missing cutscene parent")?;
                rotation = menu::product(key.local_rotation, rotation);
            }
            let hermite = match raw["easing"].as_i64() {
                Some(0) => false,
                Some(3) => true,
                _ => return Err("unsupported cutscene interpolation".into()),
            };
            let duration = tmp::scalar(raw, "duration")?;
            if duration <= 0. {
                return Err("nonpositive cutscene duration".into());
            }
            frames.push(Frame {
                position,
                rotation: menu::normalize(rotation),
                start,
                hermite,
            });
            start += duration;
        }
        let total = tmp::scalar(data, "totalDuration")?;
        let event = &data["returnEvent"];
        let delay = tmp::scalar(event, "timeIntoFrame")?;
        if frames.len() < 2
            || total <= 0.
            || !start.is_finite()
            || delay < 0.
            || script(&event["component"]).is_none()
            || event["destination"].as_i64() != Some(2)
        {
            return Err("Credits: invalid timeline or return event".into());
        }
        let speed = total / frames.last().unwrap().start;
        for key in &mut frames {
            key.start *= speed;
        }
        Ok(Self {
            camera,
            frames,
            return_at: total + delay * speed,
            start: None,
            returned: false,
        })
    }

    fn sample(&self, elapsed: f64) -> [[f64; 4]; 4] {
        let i = self
            .frames
            .partition_point(|key| key.start <= elapsed)
            .saturating_sub(1);
        let a = &self.frames[i];
        let Some(b) = self.frames.get(i + 1) else {
            return matrix(a.position, a.rotation, [1.; 3]);
        };
        let t = ((elapsed - a.start) / (b.start - a.start)).clamp(0., 1.);
        let t = if a.hermite { t * t * (3. - 2. * t) } else { t };
        let position = std::array::from_fn(|i| a.position[i] * (1. - t) + b.position[i] * t);
        let dot: f64 = a.rotation.iter().zip(b.rotation).map(|(a, b)| a * b).sum();
        let direction = if dot < 0. { -1. } else { 1. };
        let rotation = menu::normalize(std::array::from_fn(|i| {
            a.rotation[i] * (1. - t) + direction * b.rotation[i] * t
        }));
        matrix(position, rotation, [1.; 3])
    }

    pub fn advance(&mut self, cameras: &mut [Camera], now: Instant) -> bool {
        let elapsed = now
            .duration_since(*self.start.get_or_insert(now))
            .as_secs_f64();
        if let Some(camera) = cameras.iter_mut().find(|c| c.component_id == self.camera) {
            camera.world_matrix = self.sample(elapsed);
        }
        elapsed >= self.return_at && !std::mem::replace(&mut self.returned, true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn camera_interpolates_positions_and_handles_opposite_quaternion_signs() {
        let frame = |start, sign| Frame {
            start,
            position: [start, 0., 0.],
            rotation: [0., 0., 0., sign],
            hermite: start > 0.,
        };
        let path = Cutscene {
            camera: 1,
            frames: vec![frame(0., 1.), frame(1., -1.), frame(2., 1.)],
            return_at: 3.,
            start: None,
            returned: false,
        };
        assert_eq!(path.sample(0.5)[0], [1., 0., 0., 0.5]);
        assert_eq!(path.sample(1.25)[0][3], 1.15625);
        assert_eq!(path.sample(4.)[0][3], 2.);
    }
}
