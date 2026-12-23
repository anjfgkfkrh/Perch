use ratatui::{
    Frame,
    layout::Rect,
    style::{Color, Style},
    text::{Line, Span},
    widgets::Paragraph,
};

use super::logo_data;

#[derive(Clone, Copy)]
struct Logo {
    pixels: &'static [&'static [Option<u32>]],
}

impl Logo {
    const LARGE: Self = Self {
        pixels: logo_data::LARGE,
    };
    const SMALL: Self = Self {
        pixels: logo_data::SMALL,
    };

    fn width(self) -> u16 {
        self.pixels[0].len() as u16
    }

    fn height(self) -> u16 {
        (self.pixels.len() / 2) as u16
    }

    fn lines(self) -> Vec<Line<'static>> {
        self.pixels
            .as_chunks::<2>()
            .0
            .iter()
            .map(|[top, bottom]| {
                Line::from(
                    top.iter()
                        .zip(*bottom)
                        .map(|(&top, &bottom)| cell(top, bottom))
                        .collect::<Vec<_>>(),
                )
                .centered()
            })
            .collect()
    }
}

fn logo_size(area: Rect, reserved: u16) -> Option<Logo> {
    let height = area.height.saturating_sub(reserved);
    [Logo::LARGE, Logo::SMALL]
        .into_iter()
        .find(|logo| logo.height() <= height)
        .filter(|logo| logo.width() <= area.width)
}

pub(super) fn draw(frame: &mut Frame<'_>, area: Rect, reserved: u16) -> u16 {
    let Some(logo) = logo_size(area, reserved) else {
        return 0;
    };
    frame.render_widget(
        Paragraph::new(logo.lines()),
        Rect {
            height: logo.height(),
            ..area
        },
    );
    logo.height()
}

fn cell(top: Option<u32>, bottom: Option<u32>) -> Span<'static> {
    let rgb = |value: u32| Color::Rgb((value >> 16) as u8, (value >> 8) as u8, value as u8);
    match (top, bottom) {
        (Some(top), Some(bottom)) if top == bottom => Span::styled("█", Style::new().fg(rgb(top))),
        (Some(top), Some(bottom)) => Span::styled("▀", Style::new().fg(rgb(top)).bg(rgb(bottom))),
        (Some(top), None) => Span::styled("▀", Style::new().fg(rgb(top))),
        (None, Some(bottom)) => Span::styled("▄", Style::new().fg(rgb(bottom))),
        (None, None) => Span::raw(" "),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn logo_size_follows_height() {
        let large = Logo::LARGE.height();
        let small = Logo::SMALL.height();
        let (large_width, small_width) = (Logo::LARGE.width(), Logo::SMALL.width());
        for reserved in [0, 6] {
            assert_eq!(
                logo_size(Rect::new(0, 0, large_width, large + reserved), reserved)
                    .map(Logo::width),
                Some(large_width)
            );
            assert_eq!(
                logo_size(Rect::new(0, 0, large_width, large + reserved - 1), reserved)
                    .map(Logo::width),
                Some(small_width)
            );
            assert_eq!(
                logo_size(Rect::new(0, 0, small_width, small + reserved), reserved)
                    .map(Logo::width),
                Some(small_width)
            );
            assert!(
                logo_size(Rect::new(0, 0, small_width - 1, small + reserved), reserved).is_none()
            );
            assert!(logo_size(Rect::new(0, 0, small_width, large + reserved), reserved).is_none());
            assert!(
                logo_size(Rect::new(0, 0, large_width, small + reserved - 1), reserved).is_none()
            );
        }
    }

    #[test]
    fn half_block_cells() {
        let red = Some(0xff0000);
        let blue = Some(0x0000ff);
        assert_eq!(
            cell(red, red),
            Span::styled("█", Style::new().fg(Color::Rgb(255, 0, 0)))
        );
        assert_eq!(
            cell(red, blue),
            Span::styled(
                "▀",
                Style::new()
                    .fg(Color::Rgb(255, 0, 0))
                    .bg(Color::Rgb(0, 0, 255))
            )
        );
        assert_eq!(
            cell(red, None),
            Span::styled("▀", Style::new().fg(Color::Rgb(255, 0, 0)))
        );
        assert_eq!(
            cell(None, blue),
            Span::styled("▄", Style::new().fg(Color::Rgb(0, 0, 255)))
        );
        for logo in [Logo::LARGE, Logo::SMALL] {
            let lines = logo.lines();
            assert_eq!(lines.len(), usize::from(logo.height()));
            assert_eq!(lines[0].width(), usize::from(logo.width()));
        }
    }

    #[test]
    fn logos_use_the_svg_colors_on_a_transparent_background() {
        // assets/perch.svg: 왼쪽 새 주황, 오른쪽 새 파랑, 부리 노랑, 횃대 회색
        let svg = [0xD65D0E, 0x458588, 0xD79921, 0x928374];
        for logo in [Logo::LARGE, Logo::SMALL] {
            let pixels = logo.pixels.iter().flat_map(|row| row.iter());
            assert!(pixels.clone().flatten().all(|color| svg.contains(color)));
            for color in svg {
                assert!(pixels.clone().any(|&pixel| pixel == Some(color)));
            }
            assert_eq!(logo.pixels[0][0], None);
        }
    }

    #[test]
    fn no_separate_name_line_under_the_picture() {
        for logo in [Logo::LARGE, Logo::SMALL] {
            let lines = logo.lines();
            assert_eq!(lines.len(), logo.pixels.len() / 2);
            assert!(lines.iter().all(|line| !line.to_string().contains("perch")));
        }
    }

    #[test]
    fn transparent_pixels_are_blank() {
        assert_eq!(cell(None, None), Span::raw(" "));
    }
}
