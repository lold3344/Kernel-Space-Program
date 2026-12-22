use yaml_rust2::Yaml;

#[derive(Debug, Clone, PartialEq)]
pub struct RotationKey {
    pub time: f64,
    pub value: [f64; 4],
}

#[derive(Debug, Clone, PartialEq)]
pub struct RotationCurve {
    pub path: String,
    pub keys: Vec<RotationKey>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct AnimationClip {
    pub name: String,
    pub sample_rate: f64,
    pub start_time: f64,
    pub stop_time: f64,
    pub loop_time: bool,
    pub rotation_curves: Vec<RotationCurve>,
}

impl AnimationClip {
    pub fn from_document(document: &crate::unity::Document) -> Result<Self, String> {
        if document.class_id != 74 {
            return Err(format!(
                "document {} is not an AnimationClip",
                document.file_id
            ));
        }
        let data = &document.data["AnimationClip"];
        let name = data["m_Name"]
            .as_str()
            .ok_or("AnimationClip is missing m_Name")?
            .to_owned();
        let sample_rate = finite_number(&data["m_SampleRate"])
            .ok_or_else(|| format!("AnimationClip {name}: invalid sample rate"))?;
        if sample_rate <= 0.0 {
            return Err(format!(
                "AnimationClip {name}: sample rate must be positive"
            ));
        }
        let settings = &data["m_AnimationClipSettings"];
        let start_time = finite_number(&settings["m_StartTime"])
            .ok_or_else(|| format!("AnimationClip {name}: invalid start time"))?;
        let stop_time = finite_number(&settings["m_StopTime"])
            .ok_or_else(|| format!("AnimationClip {name}: invalid stop time"))?;
        if stop_time < start_time {
            return Err(format!(
                "AnimationClip {name}: stop time precedes start time"
            ));
        }
        let loop_time = match settings["m_LoopTime"].as_i64() {
            Some(0) => false,
            Some(1) => true,
            _ => return Err(format!("AnimationClip {name}: invalid loop flag")),
        };
        let entries = data["m_RotationCurves"]
            .as_vec()
            .ok_or_else(|| format!("AnimationClip {name}: invalid rotation curves"))?;
        let mut rotation_curves = Vec::with_capacity(entries.len());
        for (index, entry) in entries.iter().enumerate() {
            let path = entry["path"]
                .as_str()
                .ok_or_else(|| format!("AnimationClip {name}: rotation curve {index} has no path"))?
                .to_owned();
            let raw_keys = entry["curve"]["m_Curve"].as_vec().ok_or_else(|| {
                format!("AnimationClip {name}: rotation curve {index} has invalid keys")
            })?;
            let mut keys = Vec::with_capacity(raw_keys.len());
            for (key_index, raw_key) in raw_keys.iter().enumerate() {
                let time = finite_number(&raw_key["time"]).ok_or_else(|| {
                    format!("AnimationClip {name}: curve {index} key {key_index} has invalid time")
                })?;
                if keys
                    .last()
                    .is_some_and(|previous: &RotationKey| previous.time >= time)
                {
                    return Err(format!(
                        "AnimationClip {name}: curve {index} key times are not strictly increasing"
                    ));
                }
                let value = vector4(&raw_key["value"]).ok_or_else(|| {
                    format!(
                        "AnimationClip {name}: curve {index} key {key_index} has invalid quaternion"
                    )
                })?;
                keys.push(RotationKey { time, value });
            }
            rotation_curves.push(RotationCurve { path, keys });
        }
        Ok(Self {
            name,
            sample_rate,
            start_time,
            stop_time,
            loop_time,
            rotation_curves,
        })
    }
}

fn finite_number(value: &Yaml) -> Option<f64> {
    let number = value
        .as_f64()
        .or_else(|| value.as_i64().map(|number| number as f64))?;
    number.is_finite().then_some(number)
}

fn vector4(value: &Yaml) -> Option<[f64; 4]> {
    let vector = ["x", "y", "z", "w"].map(|axis| finite_number(&value[axis]));
    Some([vector[0]?, vector[1]?, vector[2]?, vector[3]?])
}

#[cfg(test)]
mod tests {
    use super::*;

    const CLIP: &str = "%YAML 1.1\n%TAG !u! tag:unity3d.com,2011:\n--- !u!74 &7400000\nAnimationClip:\n  m_Name: source_clip\n  m_SampleRate: 24\n  m_RotationCurves:\n  - curve:\n      m_Curve:\n      - time: 0\n        value: {x: 0, y: 0, z: 0, w: 1}\n      - time: 1\n        value: {x: 0, y: 0.5, z: 0, w: 0.5}\n    path: root/hand\n  m_AnimationClipSettings:\n    m_StartTime: 0\n    m_StopTime: 1\n    m_LoopTime: 1\n";

    #[test]
    fn extracts_original_rotation_curve_values_and_timing() {
        let document = crate::unity::parse(CLIP).unwrap().remove(0);
        let clip = AnimationClip::from_document(&document).unwrap();
        assert_eq!(clip.name, "source_clip");
        assert_eq!(clip.sample_rate, 24.0);
        assert_eq!(
            (clip.start_time, clip.stop_time, clip.loop_time),
            (0.0, 1.0, true)
        );
        assert_eq!(clip.rotation_curves[0].path, "root/hand");
        assert_eq!(clip.rotation_curves[0].keys[1].value, [0.0, 0.5, 0.0, 0.5]);
    }

    #[test]
    fn preserves_rotation_keys_beyond_serialized_clip_bounds() {
        let source = CLIP.replace("- time: 1\n", "- time: 1.1\n");
        let document = crate::unity::parse(&source).unwrap().remove(0);
        let clip = AnimationClip::from_document(&document).unwrap();
        assert_eq!(clip.rotation_curves[0].keys[1].time, 1.1);
    }

    #[test]
    fn reads_original_anim_a_when_available() {
        let Some(root) = crate::install_root() else {
            return;
        };
        let path = root.join("Assets/AnimationClip/animA.anim");
        let Ok(source) = std::fs::read_to_string(path) else {
            return;
        };
        let document = crate::unity::parse(&source).unwrap().remove(0);
        let clip = AnimationClip::from_document(&document).unwrap();
        assert_eq!(clip.name, "animA");
        assert_eq!(clip.sample_rate, 24.0);
        assert!(!clip.rotation_curves.is_empty());
        assert!(
            clip.rotation_curves
                .iter()
                .all(|curve| !curve.keys.is_empty())
        );
    }
}
