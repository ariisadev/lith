use super::ellipsis;
use super::motion::slide;
use super::{App, Message, clip_name, library, library::Clip, style};
use crate::desktop::Behavior;
use iced::widget::{column, container, image, row, sensor, space, stack, text};
use iced::{Alignment, Element, Length};
use std::collections::BTreeMap;
use std::path::Path;

pub(super) const GAP: f32 = 16.0;
const DETAILS: f32 = 340.0;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum GameFilter {
    All,
    Uncategorized,
    Named(String),
}

impl std::fmt::Display for GameFilter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::All => "All games",
            Self::Uncategorized => "No game",
            Self::Named(name) => name,
        })
    }
}

impl GameFilter {
    pub(super) fn of(clip: &Clip) -> Self {
        clip.category
            .clone()
            .map_or(Self::Uncategorized, Self::Named)
    }
}

/// How long ago clips may have been made.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum When {
    Any,
    Today,
    Week,
    Month,
}

impl std::fmt::Display for When {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Any => "All time",
            Self::Today => "Today",
            Self::Week => "This week",
            Self::Month => "This month",
        })
    }
}

impl When {
    fn holds(self, day: (i32, u32, u32), today: (i32, u32, u32)) -> bool {
        match self {
            Self::Any => true,
            Self::Today => day == today,
            // Weeks start on Monday.
            Self::Week => {
                let now = day_number(today);
                (now - weekday(now)..=now).contains(&day_number(day))
            }
            Self::Month => (day.0, day.1) == (today.0, today.1),
        }
    }
}

/// Days since 1970-01-01, after Howard Hinnant's `days_from_civil`.
fn day_number((year, month, day): (i32, u32, u32)) -> i64 {
    let year = i64::from(year) - i64::from(month <= 2);
    let (era, of_era) = (year.div_euclid(400), year.rem_euclid(400));
    let of_year = (153 * ((i64::from(month) + 9) % 12) + 2) / 5 + i64::from(day) - 1;
    era * 146_097 + of_era * 365 + of_era / 4 - of_era / 100 + of_year - 719_468
}

/// Monday is 0.
fn weekday(day_number: i64) -> i64 {
    (day_number + 3).rem_euclid(7)
}

/// Whether a word of a search begins a word that names the day.
fn names_day(word: &str, day: (i32, u32, u32), today: (i32, u32, u32)) -> bool {
    const WEEKDAYS: [&str; 7] = [
        "monday",
        "tuesday",
        "wednesday",
        "thursday",
        "friday",
        "saturday",
        "sunday",
    ];
    const MONTHS: [&str; 12] = [
        "january",
        "february",
        "march",
        "april",
        "may",
        "june",
        "july",
        "august",
        "september",
        "october",
        "november",
        "december",
    ];
    let (year, month, date) = day;
    let number = day_number(day);
    let ago = match day_number(today) - number {
        0 => "today",
        1 => "yesterday",
        _ => "",
    };
    [
        ago,
        WEEKDAYS[weekday(number) as usize],
        MONTHS[(month as usize).clamp(1, 12) - 1],
    ]
    .iter()
    .any(|name| name.starts_with(word))
        || year.to_string() == word
        || date.to_string() == word
        || format!("{year:04}-{month:02}-{date:02}").starts_with(word)
}

/// Every word has to fit the name, the game or the date.
fn found(clip: &Clip, words: &[String], today: (i32, u32, u32)) -> bool {
    if words.is_empty() {
        return true;
    }
    let shown = title(clip).to_lowercase();
    let file = clip_name(&clip.path).to_lowercase();
    let game = clip.category.as_deref().unwrap_or_default().to_lowercase();
    words.iter().all(|word| {
        shown.contains(word)
            || game.contains(word)
            // Names that Lith made up are full of digits that say nothing.
            || !word.bytes().all(|byte| byte.is_ascii_digit()) && file.contains(word)
            || names_day(word, clip.day, today)
    })
}

pub(super) struct Game<'a> {
    pub filter: GameFilter,
    pub count: usize,
    pub size: u64,
    pub latest: &'a Clip,
}

/// Clips by category, most recently used first. `clips` must be newest first.
pub(super) fn games(clips: &[Clip]) -> Vec<Game<'_>> {
    let mut groups: BTreeMap<Option<&str>, Game<'_>> = BTreeMap::new();
    for clip in clips {
        let game = groups.entry(clip.category.as_deref()).or_insert(Game {
            filter: GameFilter::of(clip),
            count: 0,
            size: 0,
            latest: clip,
        });
        game.count += 1;
        game.size += clip.size;
    }
    let mut games: Vec<_> = groups.into_values().collect();
    games.sort_by_key(|game| std::cmp::Reverse(game.latest.date));
    games
}

fn filter<'a>(
    clips: &'a [Clip],
    search: &str,
    game: &GameFilter,
    favorites: bool,
    (when, today): (When, (i32, u32, u32)),
    sort: &str,
) -> Vec<&'a Clip> {
    let words: Vec<_> = search.split_whitespace().map(str::to_lowercase).collect();
    let mut clips: Vec<_> = clips
        .iter()
        .filter(|clip| {
            (!favorites || clip.favorite)
                && (*game == GameFilter::All || *game == GameFilter::of(clip))
                && when.holds(clip.day, today)
                && found(clip, &words, today)
        })
        .collect();
    match sort {
        "Oldest" => clips.reverse(),
        "Name" => clips.sort_by_cached_key(|clip| title(clip).to_lowercase()),
        "Largest" => clips.sort_by_key(|clip| std::cmp::Reverse(clip.size)),
        _ => {}
    }
    clips
}

pub(super) fn card_width(width: f32, columns: usize) -> f32 {
    ((width - GAP * (columns - 1) as f32) / columns as f32).floor()
}

fn column_count(width: f32) -> usize {
    (((width + GAP) / (250.0 + GAP)) as usize).max(1)
}

impl App {
    pub(super) fn filtered_clips(&self) -> Vec<&Clip> {
        filter(
            &self.clips,
            &self.search,
            &self.game,
            self.favorites_only,
            (self.when, library::local_day(now())),
            &self.sort,
        )
    }

    /// Whether the details pane fits beside the grid instead of replacing it.
    fn split_details(&self) -> bool {
        self.content_width() >= 720.0
    }

    /// Width available to the grid, without its scrollbar.
    fn grid_width(&self) -> f32 {
        self.content_width()
            - 14.0
            - if self.selected.is_some() && self.split_details() {
                DETAILS + 20.0
            } else {
                0.0
            }
    }

    pub(super) fn grid_columns(&self) -> usize {
        column_count(self.grid_width())
    }

    /// Scroll offset of the row that holds a clip.
    pub(super) fn grid_offset(&self, index: usize) -> f32 {
        let columns = self.grid_columns();
        let thumbnail = card_width(self.grid_width(), columns) * 9.0 / 16.0;
        (index / columns) as f32 * (thumbnail + GAP)
    }

    /// A 16:9 preview that asks for its image only while it is on screen.
    fn thumbnail(&self, path: &Path, width: f32) -> Element<'_, Message> {
        let height = width * 9.0 / 16.0;
        let content: Element<'_, Message> = match self.previews.get(path) {
            Some(Ok(preview)) => image(preview.image.clone())
                .width(width)
                .height(height)
                .border_radius(style::RADIUS_PICTURE)
                .into(),
            state => container(
                style::note(if state.is_some() { "No preview" } else { "" }).size(style::TINY),
            )
            .center_x(width)
            .center_y(height)
            .style(style::placeholder)
            .into(),
        };
        sensor(content)
            .key(path.to_owned())
            .on_show({
                let path = path.to_owned();
                move |_| Message::ThumbnailShown(path.clone())
            })
            .on_hide(Message::ThumbnailHidden(path.to_owned()))
            .into()
    }

    /// A clip as its picture, with what it is written on it. Pointing at it offers its actions.
    pub(super) fn clip_card(&self, clip: &Clip, width: f32) -> Element<'_, Message> {
        let height = (width * 9.0 / 16.0).round();
        let in_library = self.tab == super::Tab::Clips;
        let selecting = in_library && self.selecting;
        let marked = in_library && self.marked.contains(&clip.path);
        let open = in_library && !selecting && self.selected.as_ref() == Some(&clip.path);
        // Where the arrow keys are while clips are being chosen.
        let pointed = selecting && self.cursor.as_ref() == Some(&clip.path);
        let hovered = self.hovered.as_ref() == Some(&clip.path);
        let large = width > 420.0;
        let name = title(clip);

        let mut about = row![].spacing(8).align_y(Alignment::Center);
        if let Some(game) = &clip.category {
            about = about.push(style::monogram(game, if large { 26.0 } else { 20.0 }));
        }
        let mut words = style::ago(clip.date);
        // A title that is the game already says which game it was.
        if let Some(game) = clip.category.as_ref().filter(|game| **game != name) {
            words = format!("{game}, {words}");
        }
        about = about.push(ellipsis::line(
            words,
            if large { style::SMALL } else { style::TINY },
            style::FONT,
        ));
        let caption = column![
            ellipsis::line(name, if large { 25.0 } else { 16.0 }, style::STRONG),
            about,
        ]
        .spacing(if large { 7 } else { 4 });

        let mut corner = row![space().width(Length::Fill)]
            .spacing(6)
            .align_y(Alignment::Center);
        if selecting {
            corner = row![
                container(if marked {
                    Element::from(style::icon(style::CHECK, 18.0, style::on_accent))
                } else {
                    space().width(18).height(18).into()
                })
                .padding(4)
                .style(move |theme| style::mark(theme, marked)),
                space().width(Length::Fill)
            ];
        } else if clip.favorite && !hovered {
            corner = corner.push(
                container(style::icon(style::STAR, 14.0, style::favorite))
                    .padding(6)
                    .style(style::badge),
            );
        }
        if let Some(Ok(preview)) = self.previews.get(&clip.path)
            && let Some(seconds) = preview.seconds
            && (!hovered || selecting)
        {
            corner = corner.push(
                container(
                    text(style::clock(seconds))
                        .size(style::TINY)
                        .font(style::MEDIUM),
                )
                .padding([4, 10])
                .style(style::badge),
            );
        }
        if hovered && !selecting {
            let idle = !self.acting && !self.loading;
            let act = |icon, hint: &'static str, message: Message| {
                style::picture_button(icon, hint, idle.then_some(message))
            };
            corner = corner
                .push(act(
                    if clip.favorite {
                        style::STAR
                    } else {
                        style::STAR_OUTLINE
                    },
                    if clip.favorite {
                        "Remove from favorites"
                    } else {
                        "Add to favorites"
                    },
                    Message::FavoriteClip(clip.path.clone(), !clip.favorite),
                ))
                .push(act(
                    style::SCISSORS,
                    "Edit",
                    Message::EditClip(clip.path.clone()),
                ));
        }

        let mut layers = stack![
            self.thumbnail(&clip.path, width),
            container(space())
                .width(width)
                .height(height)
                .style(style::scrim),
            container(column![corner, space().height(Length::Fill), caption])
                .width(width)
                .height(height)
                .padding(if large { 18 } else { 12 })
                .clip(true)
                .style(|_| container::Style {
                    text_color: Some(style::on_picture(&iced::Theme::Dark)),
                    ..Default::default()
                }),
        ];
        if hovered && !selecting {
            let size: f32 = if large { 76.0 } else { 54.0 };
            // It rises to meet the pointer.
            layers = layers.push(slide(
                container(
                    super::controls::button(
                        container(style::icon(style::PLAY, size * 0.44, style::on_accent))
                            .center(Length::Fill),
                    )
                    .padding(0)
                    .width(size)
                    .height(size)
                    .style(style::primary)
                    .on_press(Message::Open(clip.path.clone())),
                )
                .center_x(width)
                .center_y(height),
                iced::Vector::new(0.0, 14.0),
                0,
                true,
            ));
        }
        if marked || open || pointed {
            layers = layers.push(container(space()).width(width).height(height).style(
                move |theme: &iced::Theme| {
                    let mut ring = style::selection(theme);
                    // Lavender means chosen; where the keys are is not that.
                    if pointed {
                        ring.border.color = theme.palette().text;
                    }
                    ring
                },
            ));
        }
        iced::widget::mouse_area(layers)
            .on_press(Message::Select(clip.path.clone()))
            .on_double_click(Message::Open(clip.path.clone()))
            .on_enter(Message::Hover(clip.path.clone()))
            .on_exit(Message::Unhover(clip.path.clone()))
            .interaction(iced::mouse::Interaction::Pointer)
            .into()
    }

    pub(super) fn clips_view(&self) -> Element<'_, Message> {
        let clips = self.filtered_clips();
        let split = self.split_details();
        let total: u64 = clips.iter().map(|clip| clip.size).sum();
        let count = if self.loading && self.clips.is_empty() {
            "Loading…".into()
        } else {
            format!("{}, {}", clip_count(clips.len()), style::size(total))
        };
        let header = row![
            style::title("Clips"),
            container(style::note(count))
                .padding([4, 0])
                .width(Length::Fill),
            style::icon_button(
                style::FOLDER,
                "Open the clip folder",
                style::body,
                Some(Message::Open(self.prefs.settings.output.clone())),
            ),
            style::action(
                if self.selecting { "Done" } else { "Select" },
                style::secondary
            )
            .on_press_maybe(
                (!self.clips.is_empty()).then_some(Message::Selecting(!self.selecting))
            ),
        ]
        .spacing(12)
        .align_y(Alignment::Center);

        let details = self
            .selected
            .as_ref()
            .filter(|_| !self.selecting)
            .and_then(|path| self.clips.iter().find(|clip| &clip.path == path));
        if let Some(clip) = details
            && !split
        {
            return column![
                style::icon_action(style::LEFT, "All clips", style::secondary, style::body)
                    .on_press(Message::Deselect),
                column![
                    self.delete_question(),
                    style::scroll(
                        container(self.details(clip, (self.content_width() - 14.0).min(520.0)))
                            .padding(iced::Padding::default().right(14.0))
                    )
                    .height(Length::Fill),
                ],
            ]
            .spacing(style::GROUP)
            .into();
        }

        let grid: Element<'_, Message> = if clips.is_empty() {
            self.no_clips()
        } else {
            let width = card_width(self.grid_width(), self.grid_columns());
            let mut grid = column![
                row(clips
                    .iter()
                    .take(self.visible_clips)
                    .map(|clip| self.clip_card(clip, width)))
                .spacing(GAP)
                .wrap()
                .vertical_spacing(GAP)
            ]
            .spacing(GAP);
            if clips.len() > self.visible_clips {
                grid = grid.push(
                    style::action("Show more clips", style::secondary).on_press(Message::MoreClips),
                );
            }
            style::scroll(grid)
                .id("clip-grid")
                .width(Length::Fill)
                .height(Length::Fill)
                .into()
        };
        let mut panes = row![container(grid).width(Length::Fill)]
            .spacing(20)
            .height(Length::Fill);
        if let Some(clip) = details {
            let detail =
                style::scroll(container(self.details(clip, DETAILS - 36.0)).padding([18, 18]))
                    .height(Length::Fill);
            panes = panes.push(slide(
                container(
                    container(column![self.delete_question(), detail])
                        .width(DETAILS)
                        .height(Length::Fill)
                        .style(style::surface),
                )
                .padding(iced::Padding::ZERO.bottom(20)),
                iced::Vector::new(40.0, 0.0),
                0,
                true,
            ));
        }
        let toolbar = if self.selecting {
            self.selection_bar(split)
        } else {
            self.filter_bar()
        };
        column![header, toolbar, panes].spacing(style::GROUP).into()
    }

    fn no_clips(&self) -> Element<'_, Message> {
        let (heading, explanation, action) = if self.loading {
            ("Loading clips…", "", None)
        } else if self.clips.is_empty() {
            (
                "No clips yet",
                "Turn on instant replay, then save the moments you want to keep.",
                Some(("Go to Overview", Message::Navigate(super::Tab::Overview))),
            )
        } else {
            (
                "No matching clips",
                "Try other words or another time, or show every clip again.",
                Some(("Clear filters", Message::ClearFilters)),
            )
        };
        let mut content = column![
            style::cairn(190.0),
            text(heading).size(26).font(style::STRONG),
            style::note(explanation)
        ]
        .spacing(8)
        .align_x(Alignment::Center);
        if let Some((label, message)) = action {
            content = content.push(
                container(style::action(label, style::primary).on_press(message)).padding([12, 0]),
            );
        }
        container(content)
            .center_x(Length::Fill)
            .center_y(Length::Fill)
            .into()
    }

    fn filter_bar(&self) -> Element<'_, Message> {
        let search = stack![
            style::input("Search by name, game or date", &self.search)
                .id("clip-search")
                .padding(iced::Padding::from([11, 18]).left(44))
                .on_input(Message::Search),
            container(style::icon(style::SEARCH, style::ICON, style::muted))
                .padding(iced::Padding::ZERO.left(16))
                .center_y(style::CONTROL),
        ];
        let sort = style::select(
            ["Newest", "Oldest", "Name", "Largest"],
            Some(self.sort.as_str()),
            |sort| Message::Sort(sort.into()),
        )
        .width(122);
        let when = style::select(
            [When::Any, When::Today, When::Week, When::Month],
            Some(self.when),
            Message::When,
        )
        .width(138);
        let star = style::icon(
            style::STAR,
            15.0,
            if self.favorites_only {
                style::on_container
            } else {
                style::muted
            },
        );
        let all = self.game == GameFilter::All && !self.favorites_only;
        let mut chips = row![
            chip("All".into(), all, None, Message::ShowAll),
            chip(
                "Favorites".into(),
                self.favorites_only,
                Some(star.into()),
                Message::FavoritesOnly(!self.favorites_only)
            ),
        ]
        .spacing(style::NEAR);
        for game in games(&self.clips) {
            let mark = match &game.filter {
                GameFilter::Named(name) => Some(style::monogram(name, 22.0)),
                _ => None,
            };
            let active = self.game == game.filter;
            // Pressing the current game again shows every game.
            let next = if active {
                GameFilter::All
            } else {
                game.filter.clone()
            };
            chips = chips.push(chip(
                game.filter.to_string(),
                active,
                mark,
                Message::Game(next),
            ));
        }
        // A plain wheel cannot move a row sideways, so a full row needs its bar. The room for it
        // is only taken while there is one.
        let chips = style::scroll(chips)
            .direction(iced::widget::scrollable::Direction::Horizontal(
                style::scrollbar().spacing(6),
            ))
            .width(Length::Fill);
        column![row![search, when, sort].spacing(style::NEAR), chips]
            .spacing(12)
            .into()
    }

    fn selection_bar<'a>(&'a self, split: bool) -> Element<'a, Message> {
        let marked: Vec<_> = self
            .clips
            .iter()
            .filter(|clip| self.marked.contains(&clip.path))
            .collect();
        let idle = !self.acting && !self.loading && !marked.is_empty();
        let size: u64 = marked.iter().map(|clip| clip.size).sum();
        let words = if self.confirm_delete {
            format!(
                "Move {} to the trash? Press Delete again to confirm.",
                clip_count(marked.len())
            )
        } else if marked.is_empty() {
            "Choose clips to change together.".into()
        } else {
            format!(
                "{} selected, {}",
                clip_count(marked.len()),
                style::size(size)
            )
        };
        // Iced hands a button's focus to whatever takes its place, so the question and the usual
        // actions each have a place of their own.
        let place = |actions: iced::widget::Row<'a, Message>| -> Element<'a, Message> {
            let actions = actions.spacing(style::NEAR);
            if split {
                actions.into()
            } else {
                actions.wrap().vertical_spacing(style::NEAR).into()
            }
        };
        let actions = if self.confirm_delete {
            row![
                space(),
                place(row![
                    style::action("Move to trash", style::destructive)
                        .on_press_maybe(idle.then_some(Message::Delete)),
                    style::action("Cancel", style::secondary).on_press(Message::CancelDelete),
                ])
            ]
        } else {
            let all_favorite = !marked.is_empty() && marked.iter().all(|clip| clip.favorite);
            row![
                place(row![
                    style::action("Select all", style::secondary).on_press(Message::MarkAll),
                    style::action(
                        if all_favorite {
                            "Remove from favorites"
                        } else {
                            "Add to favorites"
                        },
                        style::secondary
                    )
                    .on_press_maybe(idle.then_some(Message::Favorite(!all_favorite))),
                    style::action("Move to trash", style::danger)
                        .on_press_maybe(idle.then_some(Message::ConfirmDelete)),
                ]),
                space()
            ]
        };
        if split {
            row![
                container(text(words).size(style::SMALL)).width(Length::Fill),
                actions
            ]
            .align_y(Alignment::Center)
            .height(style::CONTROL)
            .into()
        } else {
            column![
                container(text(words).size(style::SMALL)).center_y(style::CONTROL),
                actions
            ]
            .spacing(style::NEAR)
            .into()
        }
    }

    fn details<'a>(&'a self, clip: &'a Clip, width: f32) -> Element<'a, Message> {
        let path = &clip.path;
        let idle = !self.acting && !self.loading;
        let info = match self.previews.get(path) {
            Some(Ok(preview)) => preview.info.clone(),
            Some(Err(error)) => format!("No preview: {error}"),
            None => "Reading clip…".into(),
        };
        let summary = column![
            text(title(clip))
                .size(23)
                .font(style::STRONG)
                .wrapping(text::Wrapping::WordOrGlyph),
            style::note(format!(
                "{}, {}",
                style::ago(clip.date),
                style::size(clip.size)
            )),
            style::note(info),
        ]
        .spacing(3);
        let actions = row![
            style::icon_action(style::PLAY, "Play", style::primary, style::on_accent)
                .on_press(Message::Open(path.clone())),
            style::icon_action(style::SCISSORS, "Edit", style::secondary, style::body)
                .on_press_maybe(idle.then(|| Message::EditClip(path.clone()))),
            space().width(Length::Fill),
            style::icon_button(
                if clip.favorite {
                    style::STAR
                } else {
                    style::STAR_OUTLINE
                },
                if clip.favorite {
                    "Remove from favorites"
                } else {
                    "Add to favorites"
                },
                if clip.favorite {
                    style::accent
                } else {
                    style::body
                },
                idle.then_some(Message::Favorite(!clip.favorite)),
            ),
            style::icon_button(
                style::FOLDER,
                "Open its folder",
                style::body,
                Some(Message::Open(self.prefs.settings.output.clone())),
            ),
            style::icon_button(
                style::TRASH,
                "Move to trash",
                style::failure,
                (idle && !self.confirm_delete).then_some(Message::ConfirmDelete),
            ),
        ]
        .spacing(4)
        .align_y(Alignment::Center);

        let renamed = path.file_stem().is_some_and(|stem| *stem != *self.rename);
        let can_rename = idle && renamed && library::valid_name(&self.rename);
        let mut rename = column![
            style::note("File name"),
            row![
                style::input("Clip name", &self.rename)
                    .on_input(Message::RenameText)
                    .on_submit_maybe(can_rename.then_some(Message::Rename)),
                style::action("Rename", style::secondary)
                    .on_press_maybe(can_rename.then_some(Message::Rename)),
            ]
            .spacing(style::NEAR),
        ]
        .spacing(6);
        if renamed && !library::valid_name(&self.rename) {
            rename = rename.push(
                style::note("Use up to 64 letters, digits, hyphens or underscores.").style(
                    |theme| text::Style {
                        color: Some(style::warning(theme)),
                    },
                ),
            );
        }

        let game = self.category.trim();
        let set_category = (idle && !game.is_empty() && clip.category.as_deref() != Some(game))
            .then(|| Message::SetCategory(Some(self.category.clone())));
        let mut category = column![
            style::note("Game"),
            row![
                style::input("Which game is this?", &self.category)
                    .on_input(Message::CategoryText)
                    .on_submit_maybe(set_category.clone()),
                style::action("Set", style::secondary).on_press_maybe(set_category),
            ]
            .spacing(style::NEAR),
        ]
        .spacing(6);
        if clip.category.is_some() {
            category = category.push(
                style::text_link("Reset to the detected game")
                    .on_press_maybe(idle.then_some(Message::SetCategory(None))),
            );
        }

        let mut content = column![].spacing(14);
        if self.split_details() {
            content = content.push(
                row![
                    container(match &clip.category {
                        Some(game) => row![
                            style::monogram(game, 28.0),
                            text(game.as_str()).font(style::MEDIUM)
                        ]
                        .spacing(10)
                        .align_y(Alignment::Center),
                        None => row![style::note("No game")],
                    })
                    .width(Length::Fill),
                    style::icon_button(
                        style::CLOSE,
                        "Close",
                        style::muted,
                        Some(Message::Deselect)
                    ),
                ]
                .align_y(Alignment::Center),
            );
        }
        content = content
            .push(self.thumbnail(path, width))
            .push(summary)
            .push(actions);
        content
            .push(style::line())
            .push(rename)
            .push(category)
            .push(style::line())
            .push(self.smaller_copy(idle))
            .max_width(width)
            .into()
    }

    /// The question whether to delete the open clip. It stays out of the scrolling details, so
    /// that it can be read whenever Delete would answer it.
    fn delete_question(&self) -> Element<'_, Message> {
        if !self.confirm_delete {
            return space().height(0).into();
        }
        let idle = !self.acting && !self.loading;
        let question = column![
            text("Move this clip to the trash?").size(style::SMALL),
            style::note("Press Delete again to confirm. You can restore it from there."),
            row![
                style::action("Move to trash", style::destructive)
                    .on_press_maybe(idle.then_some(Message::Delete)),
                style::action("Cancel", style::secondary).on_press(Message::CancelDelete),
            ]
            .spacing(style::NEAR),
        ]
        .spacing(style::NEAR);
        container(question)
            .padding(16)
            .width(Length::Fill)
            .style(|theme| {
                style::filled_shape(
                    theme.extended_palette().background.neutral.color,
                    style::RADIUS_PICTURE,
                )
            })
            .into()
    }

    /// Smart Export: a copy that stays under a file size.
    fn smaller_copy(&self, idle: bool) -> Element<'_, Message> {
        let mut copy = column![
            text("Make a smaller copy"),
            style::note("For sites that limit file sizes. The original stays as it is."),
        ]
        .spacing(6);
        if let Some(progress) = &self.compression {
            let progress = progress.lock().unwrap().clone();
            let percent = progress
                .rsplit(' ')
                .next()
                .and_then(|part| part.strip_suffix('%')?.parse().ok())
                .unwrap_or(0.0);
            return copy
                .push(style::progress(0.0..=100.0, percent))
                .push(style::note(progress))
                .spacing(10)
                .into();
        }
        let sizes: Vec<_> = self
            .prefs
            .export_presets
            .iter()
            .map(|size| (format!("{size} MB"), size.clone()))
            .collect();
        if sizes.len() <= 4 {
            copy = copy.push(style::segments(
                sizes,
                &self.export_target,
                Message::ExportTarget,
            ));
        } else {
            copy = copy.push(
                style::select(
                    self.prefs.export_presets.as_slice(),
                    Some(&self.export_target),
                    Message::ExportTarget,
                )
                .width(Length::Fill),
            );
        }
        copy.push(
            row![
                style::input("Size in MB", &self.export_target).on_input(Message::ExportTarget),
                style::note("MB"),
                style::select(
                    ["Auto", "Hardware", "Software"],
                    Some(self.export_encoder),
                    Message::ExportEncoder,
                )
                .width(110),
            ]
            .spacing(style::NEAR)
            .align_y(Alignment::Center),
        )
        .push(
            style::action("Make copy", style::secondary)
                .on_press_maybe((idle && !self.confirm_delete).then_some(Message::Compress)),
        )
        .push(style::note(self.compression_notice.as_str()))
        .spacing(10)
        .into()
    }

    /// The rule that turns instant replay on with a game, and the games it leaves alone.
    fn game_rule(&self) -> Element<'_, Message> {
        let behavior = self.prefs.behavior;
        let row = |title, explanation, on: bool, message: Message| {
            row![
                column![text(title).font(style::MEDIUM), style::note(explanation)]
                    .spacing(2)
                    .width(Length::Fill),
                super::controls::switch(on, (!self.saving).then_some(message)),
            ]
            .spacing(style::SECTION_GAP)
            .align_y(Alignment::Center)
        };
        let mut rule = column![row(
            "Turn on instant replay when a game starts",
            "Lith looks for running Steam games every few seconds and tells you when it turns replay on or off.",
            behavior.replay_with_games,
            Message::Behavior(Behavior {
                replay_with_games: !behavior.replay_with_games,
                ..behavior
            }),
        )]
        .spacing(16);
        if behavior.replay_with_games {
            rule = rule.push(row(
                "Turn it off when the game ends",
                "Only if the game turned it on. What you turn on or off yourself stays.",
                behavior.stop_with_games,
                Message::Behavior(Behavior {
                    stop_with_games: !behavior.stop_with_games,
                    ..behavior
                }),
            ));
            let games: Element<'_, Message> = match &self.installed_games {
                None => style::note("Looking for installed games…").into(),
                Some(games) if games.is_empty() => {
                    style::note("No installed Steam games were found.").into()
                }
                Some(games) => iced::widget::Row::with_children(games.iter().map(|game| {
                    let never = self.prefs.never_replay_for.contains(&game.app_id);
                    chip(
                        game.name.clone(),
                        never,
                        None,
                        Message::NeverReplayFor(game.app_id.clone()),
                    )
                }))
                .spacing(style::NEAR)
                .wrap()
                .vertical_spacing(style::NEAR)
                .into(),
            };
            rule = rule.push(
                column![
                    text("Never for these games").font(style::MEDIUM),
                    style::note("Press a game to leave it out."),
                    games,
                ]
                .spacing(8),
            );
        }
        container(rule)
            .padding([18, 24])
            .style(style::surface)
            .into()
    }

    pub(super) fn games_view(&self) -> Element<'_, Message> {
        let width = self.content_width();
        let columns = ((width / 340.0) as usize).max(1);
        let card = card_width(width, columns);
        let games = games(&self.clips);
        let list: Element<'_, Message> = if games.is_empty() {
            style::note(if self.loading {
                "Loading clips…"
            } else {
                "Once you save a replay, its game appears here."
            })
            .into()
        } else {
            row(games.into_iter().map(|game| {
                let height = (card * 9.0 / 16.0).round();
                let name = game.filter.to_string();
                let about = column![
                    ellipsis::line(name.clone(), 22.0, style::STRONG),
                    text(format!(
                        "{}, {}",
                        clip_count(game.count),
                        style::size(game.size)
                    ))
                    .size(style::SMALL),
                ]
                .spacing(4);
                let caption = row![style::monogram(&name, 46.0), about]
                    .spacing(14)
                    .align_y(Alignment::Center);
                super::controls::button(stack![
                    self.thumbnail(&game.latest.path, card),
                    container(space())
                        .width(card)
                        .height(height)
                        .style(style::scrim),
                    container(caption)
                        .width(card)
                        .height(height)
                        .padding(18)
                        .clip(true)
                        .align_bottom(height)
                        .style(|_| container::Style {
                            text_color: Some(style::on_picture(&iced::Theme::Dark)),
                            ..Default::default()
                        }),
                ])
                .padding(0)
                .style(style::picture)
                .on_press(Message::OpenGame(game.filter))
                .into()
            }))
            .spacing(GAP)
            .wrap()
            .vertical_spacing(GAP)
            .into()
        };
        column![
            style::title("Games"),
            container(
                row![
                    column![
                        text("Recognize games automatically").font(style::MEDIUM),
                        style::note(
                            "New clips are sorted by the Steam game that is running. A game you set yourself is never changed."
                        ),
                    ]
                    .spacing(2)
                    .width(Length::Fill),
                    super::controls::switch(
                        self.prefs.auto_game_detection,
                        (!self.saving).then_some(Message::AutoGameDetection(
                            !self.prefs.auto_game_detection
                        ))
                    ),
                ]
                .spacing(style::SECTION_GAP)
                .align_y(Alignment::Center)
            )
            .padding([18, 24])
            .style(style::surface),
            self.game_rule(),
            list,
        ]
        .spacing(24)
        .into()
    }
}

/// A filter that can be switched on.
fn chip<'a>(
    label: String,
    active: bool,
    mark: Option<Element<'a, Message>>,
    message: Message,
) -> Element<'a, Message> {
    let mut content = row![].spacing(8).align_y(Alignment::Center);
    if let Some(mark) = mark {
        content = content.push(mark);
    }
    let content = content.push(
        text(label)
            .size(style::SMALL)
            .font(style::MEDIUM)
            .wrapping(text::Wrapping::None),
    );
    super::controls::button(container(content).center_y(Length::Fill))
        .padding([0, 14])
        .height(36)
        .style(if active {
            style::chosen
        } else {
            style::secondary
        })
        .on_press(message)
        .into()
}

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |time| time.as_secs())
}

fn clip_count(count: usize) -> String {
    if count == 1 {
        "1 clip".into()
    } else {
        format!("{count} clips")
    }
}

/// A clip's name for people. Names that Lith made up from the time become the game, if known.
pub(super) fn title(clip: &Clip) -> String {
    let stem = clip
        .path
        .file_stem()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    let (mut name, mut suffix) = (stem.as_str(), "");
    for (ending, words) in [("-edited", " (edited)"), ("-compressed", " (smaller copy)")] {
        // A second copy ends in a number, as in "-edited-1".
        let base = name.trim_end_matches(|c: char| c.is_ascii_digit());
        let base = base.strip_suffix('-').unwrap_or(name);
        if let Some(original) = name.strip_suffix(ending).or(base.strip_suffix(ending)) {
            (name, suffix) = (original, words);
            break;
        }
    }
    let mut parts = name.rsplitn(3, '-');
    let numbered = |part: Option<&str>, digits| {
        part.is_some_and(|part| part.len() >= digits && part.bytes().all(|b| b.is_ascii_digit()))
    };
    let automatic =
        numbered(parts.next(), 1) && numbered(parts.next(), 10) && parts.next().is_some();
    let name = if automatic {
        clip.category.clone().unwrap_or_else(|| "Replay".into())
    } else {
        name.replace(['-', '_'], " ")
    };
    name + suffix
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filters_sorts_and_groups_clips() {
        let dir = std::env::temp_dir().join(format!(
            "lith-clips-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir(&dir).unwrap();
        for (name, size) in [("b", 10), ("a", 30), ("c", 20)] {
            std::fs::write(dir.join(format!("{name}.mp4")), vec![0; size]).unwrap();
        }
        let mut clips = library::scan(&dir).unwrap();
        std::fs::remove_dir_all(dir).unwrap();
        for (name, category, expected) in [
            ("lith-1766999000123-0", None, "Replay"),
            ("lith-1766999000123-0", Some("Hades"), "Hades"),
            (
                "my-prefix-1766999000123-2-edited-1",
                Some("Hades"),
                "Hades (edited)",
            ),
            ("ace_clutch-3", Some("Hades"), "ace clutch 3"),
            ("boss-compressed", None, "boss (smaller copy)"),
        ] {
            let mut clip = clips[0].clone();
            clip.path = format!("/clips/{name}.mp4").into();
            clip.category = category.map(String::from);
            assert_eq!(title(&clip), expected, "{name}");
        }
        clips.sort_by_key(|clip| clip.size);
        for (clip, date) in clips.iter_mut().zip([3, 2, 1]) {
            clip.date = date;
        }
        // Newest first: b (10 bytes), c (20 bytes), a (30 bytes).
        clips[1].category = Some("Quake".into());
        clips[2].category = Some("Quake".into());
        clips[2].favorite = true;
        let names = |search, game: &GameFilter, favorites, sort| -> String {
            let today = (2026, 12, 30);
            filter(&clips, search, game, favorites, (When::Any, today), sort)
                .iter()
                .map(|clip| title(clip))
                .collect()
        };
        let all = GameFilter::All;
        assert_eq!(names("", &all, false, "Newest"), "bca");
        assert_eq!(names("", &all, false, "Oldest"), "acb");
        assert_eq!(names("", &all, false, "Name"), "abc");
        assert_eq!(names("", &all, false, "Largest"), "acb");
        assert_eq!(names("quake", &all, false, "Newest"), "ca");
        assert_eq!(names("", &all, true, "Newest"), "a");
        assert_eq!(names("", &GameFilter::Uncategorized, false, "Newest"), "b");
        let quake = GameFilter::Named("Quake".into());
        assert_eq!(names("", &quake, false, "Newest"), "ca");

        let games = games(&clips);
        assert_eq!(games.len(), 2);
        assert_eq!(games[0].filter, GameFilter::Uncategorized);
        assert_eq!((games[1].count, games[1].size), (2, 50));
        assert_eq!(title(games[1].latest), "c");
    }

    #[test]
    fn search_takes_words_of_names_games_and_dates() {
        let mut clip = Clip::at("/clips/lith-1766999000123-0.mp4");
        clip.category = Some("Hades".into());
        clip.day = (2026, 12, 29);
        let today = (2026, 12, 30);
        let finds = |search: &str| {
            let words: Vec<_> = search.split_whitespace().map(str::to_owned).collect();
            found(&clip, &words, today)
        };
        for search in [
            "",
            "had",
            "yesterday",
            "hades dec",
            "tuesday 29",
            "2026-12",
            "lith",
        ] {
            assert!(finds(search), "{search}");
        }
        // "1766" is only in the made-up file name.
        for search in ["today", "hades june", "2025", "1766", "ember"] {
            assert!(!finds(search), "{search}");
        }
    }

    #[test]
    fn time_filters_follow_the_calendar() {
        // A Wednesday.
        let today = (2026, 12, 30);
        assert_eq!(weekday(day_number(today)), 2);
        assert_eq!(day_number((1970, 1, 1)), 0);
        let holds = |when: When, day| when.holds(day, today);
        assert!(holds(When::Today, today) && !holds(When::Today, (2026, 12, 29)));
        assert!(holds(When::Week, (2026, 12, 28)) && !holds(When::Week, (2026, 12, 27)));
        assert!(holds(When::Month, (2026, 12, 1)) && !holds(When::Month, (2026, 11, 30)));
        assert!(!holds(When::Month, (2025, 12, 30)));
        // A week reaches back into the year before.
        assert!(When::Week.holds((2026, 12, 28), (2027, 1, 1)));
        assert!(holds(When::Any, (2001, 1, 1)));
    }

    #[test]
    fn grid_always_fits_its_width() {
        for width in [150.0, 419.0, 420.0, 430.0, 900.0, 3000.0] {
            let columns = column_count(width);
            let used = card_width(width, columns) * columns as f32 + GAP * (columns - 1) as f32;
            assert!(columns >= 1 && used <= width);
        }
    }
}
