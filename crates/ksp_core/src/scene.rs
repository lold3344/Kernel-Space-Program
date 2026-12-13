//! Scene identifiers and the data-driven transition matrix from KSP.
//!
//! The original class defines storage, not transition rules. Rows start absent,
//! and a newly initialized row contains 30 `false` entries.

/// Numeric values match `GameScenes.cs`, including the gap before MissionBuilder.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum GameScenes {
    Loading = 0,
    LoadingBuffer = 1,
    MainMenu = 2,
    Settings = 3,
    Credits = 4,
    SpaceCenter = 5,
    Editor = 6,
    Flight = 7,
    TrackStation = 8,
    PSystem = 9,
    MissionBuilder = 21,
}

/// Number of entries in each dimension of the original matrix.
pub const SCENE_MATRIX_SIZE: usize = 30;

/// A matrix row; its entries default to false, as in the original `bool[]`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SceneTransitions {
    pub to: [bool; SCENE_MATRIX_SIZE],
}

/// The original `From` array initially contains null rows, not false-filled rows.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SceneTransitionMatrix {
    pub from: [Option<SceneTransitions>; SCENE_MATRIX_SIZE],
}

impl SceneTransitionMatrix {
    /// Returns `None` for an uninitialized row. No transitions are inferred.
    pub fn get_transition_value(&self, from: GameScenes, to: GameScenes) -> Option<bool> {
        self.get_transition_by_index(from as usize, to as usize)
    }

    /// Access raw array indices, including unnamed scene values; out-of-range
    /// indices and uninitialized rows return `None` rather than panicking.
    pub fn get_transition_by_index(&self, from: usize, to: usize) -> Option<bool> {
        self.from.get(from)?.as_ref()?.to.get(to).copied()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn original_scene_discriminants() {
        let values = [
            GameScenes::Loading,
            GameScenes::LoadingBuffer,
            GameScenes::MainMenu,
            GameScenes::Settings,
            GameScenes::Credits,
            GameScenes::SpaceCenter,
            GameScenes::Editor,
            GameScenes::Flight,
            GameScenes::TrackStation,
            GameScenes::PSystem,
            GameScenes::MissionBuilder,
        ];
        assert_eq!(
            values.map(|scene| scene as u8),
            [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 21]
        );
    }

    #[test]
    fn rows_are_absent_until_initialized_and_default_to_false() {
        let mut matrix = SceneTransitionMatrix::default();
        assert_eq!(
            matrix.get_transition_value(GameScenes::Flight, GameScenes::Editor),
            None
        );
        matrix.from[GameScenes::Flight as usize] = Some(SceneTransitions::default());
        for to in 0..SCENE_MATRIX_SIZE {
            assert_eq!(
                matrix.get_transition_by_index(GameScenes::Flight as usize, to),
                Some(false)
            );
        }
        assert_eq!(
            matrix.get_transition_value(GameScenes::Editor, GameScenes::Flight),
            None
        );
    }

    #[test]
    fn entries_are_directed_and_support_all_bounded_indices() {
        let mut matrix = SceneTransitionMatrix::default();
        matrix.from[21] = Some(SceneTransitions::default());
        matrix.from[21].as_mut().unwrap().to[29] = true;
        assert_eq!(matrix.get_transition_by_index(21, 29), Some(true));
        assert_eq!(matrix.get_transition_by_index(21, 21), Some(false));
        assert_eq!(matrix.get_transition_by_index(29, 21), None);
        assert_eq!(matrix.get_transition_by_index(30, 0), None);
        assert_eq!(matrix.get_transition_by_index(21, 30), None);
        assert_eq!(matrix.get_transition_by_index(usize::MAX, usize::MAX), None);
    }
}
