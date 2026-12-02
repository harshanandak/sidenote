use super::{Side, company_name, list, roster};
use crate::ui::{
    State, ask, companies, nav, roles, teams,
    theme::Palette,
    widgets::{ButtonDisabled, ButtonRole, button, pane_edge, pane_layout},
};
use rune::{El, Tx, col, row};
use rune_kit::Kit;
use sidenote::core::people::{Person, key};

const DETAIL_SCROLL: &str = "people-detail-scroll";

pub(in crate::ui) fn close_detail(s: &mut State, tx: &mut Tx) -> bool {
    let Some(id) = s.people.detail.take() else {
        return false;
    };
    if !tx.focused().is_some_and(|key| key.starts_with("ask-")) {
        tx.focus(
            format!("person-open-{id}"),
            tx.by_keys() || tx.focus_visible(),
        );
    }
    true
}

fn person_card(s: &State, person: &Person, k: &Kit, p: Palette) -> El {
    let side = match person.side {
        Some(Side::OurTeam) => "Our team",
        Some(Side::External) => "External",
        None => "Relationship not set",
    };
    let name = person.name.clone();
    let company = button(
        company_name(s, person).unwrap_or("No company"),
        "person-card-company",
        ButtonRole::Ghost,
        p,
    )
    .label(format!("Choose company for {name}"))
    .button_disabled(s.company_edit_blocked())
    .on_press(move |s: &mut State| s.edit_person_company(&name));
    col()
        .key("person-card")
        .w_full()
        .items_start()
        .px(24.0)
        .pb(24.0)
        .gap(8.0)
        .child(roles::TITLE.wrap(&person.name, p.ink).role("heading"))
        .child(roles::META.wrap(side, p.soft))
        .children(
            person
                .team
                .as_ref()
                .map(|team| roles::NAME.wrap(&team.name, p.ink)),
        )
        .child(company)
        .children(
            (s.companies.person.as_deref() == Some(&person.name))
                .then(|| companies::person_editor(s, k, p)),
        )
}

pub(in crate::ui) fn view(s: &State, k: &Kit, p: Palette, narrow: bool, layer: &mut Vec<El>) -> El {
    let people = roster(s);
    let person = s
        .people
        .detail
        .as_ref()
        .and_then(|id| people.iter().find(|person| key(&person.name) == *id));
    let team = s.people.tab != 2 && s.people.team_editor.is_some();
    let body = if team {
        Some(teams::editor(s, k, p))
    } else {
        person.map(|person| person_card(s, person, k, p))
    };
    let width = (s.app_w.get() - nav::width(s)).max(0.0);
    let layout = pane_layout(width, s.app_h.get(), narrow, body.is_some());
    let covering = layout.list.is_none();
    let list_w = layout.list.map_or(width, |list| list.width);
    let mut hidden_menus = Vec::new();
    let list_layer = if covering {
        &mut hidden_menus
    } else {
        &mut *layer
    };
    let list = list(s, k, p, list_w, &people, list_layer);
    let list = if covering {
        // Keep the list's scroll and focus targets mounted beneath the covering detail.
        list.opacity(0.0).inert().a11y_hidden()
    } else {
        list
    };
    let scroll = if covering {
        DETAIL_SCROLL
    } else {
        "people-scroll"
    };
    let primary = col()
        .key("people-primary")
        .grow(1.0)
        .min_h(0.0)
        .min_w(0.0)
        .child(list)
        .child(ask::overlay(s, k, p, scroll, layer));
    let detail = layout.detail.zip(body).map(|(detail, body)| {
        let label = if covering { "‹ People" } else { "Close" };
        let close = button(label, "people-panel-close", ButtonRole::Ghost, p)
            .button_disabled(team && s.edit_busy)
            .on_press_tx(|s, tx| {
                if !close_detail(s, tx) {
                    teams::cancel(s);
                    tx.blur();
                }
            });
        let top = row().w_full().h(48.0).px(12.0).items_center();
        let top = if covering { top } else { top.justify_end() };
        let panel = col()
            .key("people-panel")
            .h_full()
            .min_h(0.0)
            .min_w(0.0)
            .fill(p.card)
            .child(top.child(close))
            .child(ask::detail_scroll(s, body, DETAIL_SCROLL, covering));
        if covering {
            // Match the live list height so a focused or expanded Ask stays below the detail.
            let height =
                rune::memo::layout_with("people-scroll", |rect| rect[3]).unwrap_or_default();
            panel.w_full().h(height).absolute(0.0, 0.0)
        } else {
            pane_edge(panel, p).w(detail.width)
        }
    });
    let page = row()
        .key("people-pane")
        .grow(1.0)
        .min_w(0.0)
        .min_h(0.0)
        .fill(p.bg);
    if covering {
        page.children(detail).child(primary)
    } else {
        page.child(primary).children(detail)
    }
}
