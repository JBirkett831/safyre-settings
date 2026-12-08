//! A page that isn't built yet.

use crate::{
    page::{Cx, Page},
    ui::{Widget, note},
};

pub struct Soon;

impl Page for Soon {
    fn view(&self, _cx: &Cx) -> Vec<Widget> {
        vec![note("Coming soon.")]
    }
}
