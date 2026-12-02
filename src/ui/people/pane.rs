use super::{Side, company_name, list, plain_enter, roster};
use crate::ui::{
    State, ask, companies, nav, roles, teams,
    theme::Palette,
    widgets::{ButtonDisabled, ButtonRole, button, pane_edge, pane_layout},
};
use rune::{El, Tx, col, row};
use rune_kit::Kit;
use sidenote::core::people::{Person, key};

const DETAIL_SCROLL: &str = "people-detail-scroll";

pub(in crate::ui) fn reveal_search(s: &mut State) {
    if s.people.covering.get() {
        s.people.detail = None;
        if s.people.team_editor_visible() {
            s.people.team_editor_hidden = true;
        }
    }
}

fn selected_person<'a>(id: &str, people: &'a [Person]) -> Option<&'a Person> {
    people.iter().find(|person| key(&person.name) == id)
}

pub(in crate::ui) fn close_detail(s: &mut State, tx: &mut Tx) -> bool {
    let Some(id) = s.people.detail.take() else {
        return false;
    };
    if selected_person(&id, &roster(s)).is_none() {
        return false;
    }
    if !tx.focused().is_some_and(|key| key.starts_with("ask-")) {
        let target = if s.people.opener_visible.get() {
            format!("person-open-{id}")
        } else {
            "people-search".into()
        };
        tx.focus(target, tx.by_keys() || tx.focus_visible());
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
    let company_label = format!("Choose company for {name}");
    let edit_company = move |s: &mut State, _: &mut Tx| s.edit_person_company(&name);
    let company = button(
        company_name(s, person).unwrap_or("No company"),
        "person-card-company",
        ButtonRole::Ghost,
        p,
    )
    .label(company_label)
    .button_disabled(s.company_edit_blocked())
    .on_press_tx(edit_company.clone())
    .on_key(plain_enter(edit_company));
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
                .then(|| companies::person_editor(s, k, p, companies::company_notice(s, p))),
        )
}

pub(in crate::ui) fn view(s: &State, k: &Kit, p: Palette, narrow: bool, layer: &mut Vec<El>) -> El {
    let people = roster(s);
    let person = s
        .people
        .detail
        .as_deref()
        .and_then(|id| selected_person(id, &people));
    let team = s.people.team_editor_visible();
    let card_edit =
        person.is_some_and(|person| s.companies.person.as_deref() == Some(&person.name));
    let body = if team {
        Some(teams::editor(s, k, p))
    } else {
        person.map(|person| person_card(s, person, k, p))
    };
    let width = (s.app_w.get() - nav::width(s)).max(0.0);
    let layout = pane_layout(width, s.app_h.get(), narrow, body.is_some());
    let covering = layout.list.is_none();
    s.people.covering.set(covering);
    let list_w = layout.list.map_or(width, |list| list.width);
    let mut hidden_menus = Vec::new();
    let list_layer = if covering {
        &mut hidden_menus
    } else {
        &mut *layer
    };
    let list = list(s, k, p, list_w, &people, card_edit, list_layer);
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
        let close = |s: &mut State, tx: &mut Tx| {
            if !close_detail(s, tx) {
                teams::cancel(s);
                tx.blur();
            }
        };
        let close = button(label, "people-panel-close", ButtonRole::Ghost, p)
            .button_disabled(team && s.edit_busy)
            .on_press_tx(close)
            .on_key(plain_enter(close));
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
        let panel = if team {
            panel
        } else {
            panel.focus_return("people-search")
        };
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
    let removed_person = person.is_none().then(|| s.people.detail.clone()).flatten();
    let covered_menu = s
        .more_menu
        .as_ref()
        .filter(|key| covering && key.starts_with("person-menu-"))
        .cloned();
    let team_editor_closed =
        s.people.team_editor.is_none() && s.people.team_editor_origin.is_some();
    let page = if removed_person.is_some() || covered_menu.is_some() || team_editor_closed {
        // Reconcile after layout, when the revealed list can accept focus.
        page.on_layout_tx(move |s: &mut State, _, tx| {
            if removed_person.is_some() && s.people.detail == removed_person {
                s.people.detail = None;
            }
            if covered_menu.is_some() && s.more_menu == covered_menu {
                s.more_menu = None;
            }
            if team_editor_closed && s.people.team_editor.is_none() {
                teams::restore_editor_focus(s, tx);
            }
        })
    } else {
        page
    };
    if covering {
        page.children(detail).child(primary)
    } else {
        page.child(primary).children(detail)
    }
}
