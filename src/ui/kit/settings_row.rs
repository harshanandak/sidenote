//! The locked settings-row primitive.
use super::tokens::{Size, Space, row_height};
use rune::{El, row};

pub fn settings_row(copy: El, control: Option<El>) -> El {
    shell().child(copy).children(control)
}

pub(crate) fn shell() -> El {
    row()
        .w_full()
        .items_center()
        .flex_wrap()
        .justify_between()
        .gap(Space::X20)
        .px(Space::X16)
        .py(Space::X9)
        .min_h(row_height(Size::SETTINGS_ROW))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rune::{Cx, Env, Runtime, col, el};

    #[test]
    fn settings_row_geometry_reads_tokens() {
        let view = |_: &(), _: &mut Cx<()>| {
            col().child(
                settings_row(
                    el().key("copy").size(20.0, 10.0).grow(1.0),
                    Some(el().key("control").size(20.0, 10.0)),
                )
                .key("settings-row"),
            )
        };
        let mut rt = Runtime::new((), view, (320.0, 100.0), Env::default());
        rt.frame(0.0);
        let row = rt.presented("settings-row").expect("row").0;
        let copy = rt.presented("copy").expect("copy").0;
        let control = rt.presented("control").expect("control").0;
        assert_eq!(row[3], Size::SETTINGS_ROW);
        assert_eq!(copy[0] - row[0], Space::X16);
        assert_eq!(control[0] - copy[0] - copy[2], Space::X20);
    }
}
