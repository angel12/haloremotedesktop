//! QR codes for phones to scan: dark on white whatever the theme, since many
//! scanners can't read a light-on-dark code.

use iced::widget::qr_code::{Data, QRCode, Style};
use iced::Color;

pub fn code(data: &Data, cell_size: f32) -> QRCode<'_> {
    iced::widget::qr_code(data)
        .cell_size(cell_size)
        .style(|_| Style {
            cell: Color::BLACK,
            background: Color::WHITE,
        })
}
