mod appearance;
mod ask;
mod foundation;
pub(in crate::ui) mod kit;
mod meeting;
mod memory;
mod notes;
mod tasks_people;

use super::State;
use std::sync::OnceLock;

pub(super) type Scene = (&'static str, fn(&mut State));

pub(super) fn all(core: &'static [Scene]) -> &'static [Scene] {
    static SCENES: OnceLock<Vec<Scene>> = OnceLock::new();
    SCENES.get_or_init(|| {
        [
            core,
            foundation::SCENES,
            meeting::SCENES,
            ask::SCENES,
            notes::SCENES,
            tasks_people::SCENES,
            memory::SCENES,
            appearance::SCENES,
            kit::SCENES,
        ]
        .into_iter()
        .flatten()
        .copied()
        .collect()
    })
}

#[cfg(test)]
mod tests {
    use crate::ui::{core_spec, spec};
    use std::collections::HashSet;

    #[test]
    fn scene_names_are_unique_across_slices() {
        let mut seen = HashSet::new();
        for &(name, _) in spec().scenes {
            assert!(seen.insert(name), "duplicate review scene: {name}");
        }
    }

    #[test]
    fn core_slice_keeps_every_existing_scene() {
        let core = core_spec().scenes;
        let scenes = spec().scenes;
        assert!(scenes.len() >= core.len());
        for (&(name, handler), &(core_name, core_handler)) in scenes.iter().zip(core) {
            assert_eq!(name, core_name);
            assert!(std::ptr::fn_addr_eq(handler, core_handler), "{name}");
        }
    }
}
