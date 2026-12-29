//! Everything that a new device needs for pairing, in one line. A camera can read it, so nobody has to
//! type the code and the address.

use std::{fmt, str::FromStr};

use qrcodegen::{QrCode, QrCodeEcc};

use super::{address::Address, code::Code};

/// It isn't a link, and that's on purpose: any app on a phone could register for those, and whoever
/// gets the code first has the computer. This is only for the camera inside of Sepulkit's own app.
const START: &str = "SEPULKIT ";

const PAIR: &str = "PAIR";

/// With more of them, the squares would get small. The first ones are the most likely to work, and as
/// soon as the two are paired, the new device knows all of them.
const MOST_ADDRESSES: usize = 4;

/// A code, and where whoever shows it can be reached.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Invitation {
    pub code: Code,
    pub addresses: Vec<Address>,
}

impl Invitation {
    pub fn new(code: Code, addresses: impl IntoIterator<Item = Address>) -> Self {
        let addresses = addresses.into_iter().take(MOST_ADDRESSES).collect();
        Self { code, addresses }
    }

    /// As a QR code. `None` if it's too long for one, and that's never the case for real addresses.
    pub fn squares(&self) -> Option<Squares> {
        // It corrects more mistakes than that, if it needs no more squares for it.
        let code = QrCode::encode_text(&self.to_string(), QrCodeEcc::Low);
        code.ok().map(Squares)
    }
}

/// `SEPULKIT PAIR/K7QF-3M9T-XW2B-8HNC/192.168.1.20/SERVER`. A QR code needs fewer squares for capital
/// letters, and in addresses, they mean the same.
impl fmt::Display for Invitation {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{START}{PAIR}/{}", self.code)?;
        for address in &self.addresses {
            write!(formatter, "/{}", address.to_string().to_ascii_uppercase())?;
        }
        Ok(())
    }
}

/// The error is for the user.
impl FromStr for Invitation {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, String> {
        let text = text.trim();
        let rest = text.strip_prefix(START);
        let mut parts = rest.ok_or("This isn't a code of Sepulkit.")?.split('/');
        if parts.next() != Some(PAIR) {
            return Err("This code needs a later version of Sepulkit.".into());
        }
        let code = parts.next().unwrap_or_default().parse()?;
        let addresses = parts.map(|part| part.to_ascii_lowercase().parse());
        let addresses: Vec<Address> = addresses.collect::<Result<_, _>>()?;
        match addresses.is_empty() {
            true => Err("The other device isn't in a network.".into()),
            false => Ok(Self { code, addresses }),
        }
    }
}

/// A QR code. Around it, there has to be some space that's as light as its light squares.
#[derive(Clone)]
pub struct Squares(QrCode);

impl Squares {
    /// How many there are beside each other, and also below each other.
    pub fn side(&self) -> i32 {
        self.0.size()
    }

    /// Counted from the left and from the top. Outside, everything is light.
    pub fn is_dark(&self, x: i32, y: i32) -> bool {
        self.0.get_module(x, y)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn addresses(all: &[&str]) -> Vec<Address> {
        all.iter().map(|it| it.parse().unwrap()).collect()
    }

    #[test]
    fn a_camera_reads_what_was_shown() {
        let code = Code::random().unwrap();
        for (shown, words) in [
            (&["192.168.1.20", "server"][..], "/192.168.1.20/SERVER"),
            (&["100.101.102.103:7400"], "/100.101.102.103:7400"),
            (
                &["fd7a:115c:a1e0::1", "[fd7a:115c:a1e0::1]:7400"],
                "/FD7A:115C:A1E0::1/[FD7A:115C:A1E0::1]:7400",
            ),
        ] {
            let invitation = Invitation::new(code.clone(), addresses(shown));
            let text = invitation.to_string();
            assert_eq!(text, format!("SEPULKIT PAIR/{code}{words}"));
            assert_eq!(text.parse().as_ref(), Ok(&invitation));
            assert_eq!(format!(" {text}\n").parse(), Ok(invitation));
        }
    }

    #[test]
    fn anything_else_is_no_invitation() {
        let code = Code::random().unwrap();
        for (text, problem) in [
            ("https://example.com", "This isn't a code of Sepulkit."),
            ("", "This isn't a code of Sepulkit."),
            ("SEPULKIT", "This isn't a code of Sepulkit."),
            (
                "SEPULKIT JOIN/1",
                "This code needs a later version of Sepulkit.",
            ),
            (
                &format!("SEPULKIT PAIR/{code}"),
                "The other device isn't in a network.",
            ),
        ] {
            assert_eq!(text.parse::<Invitation>(), Err(problem.into()), "{text}");
        }
        for wrong in [
            "SEPULKIT PAIR/K7QF/SERVER",
            &format!("SEPULKIT PAIR/{code}/A B"),
        ] {
            assert!(wrong.parse::<Invitation>().is_err(), "{wrong}");
        }
    }

    /// It should fit into a small window of a terminal.
    #[test]
    fn it_has_few_squares() {
        let all = addresses(&[
            "192.168.178.120",
            "100.101.102.103",
            "fd7a:115c:a1e0::1234:5678",
            "workstation",
            "workstation.local",
        ]);
        let invitation = Invitation::new(Code::random().unwrap(), all);
        assert_eq!(invitation.addresses.len(), 4);
        let squares = invitation.squares().unwrap();
        assert!(squares.side() <= 37, "{}", squares.side());
        // The three large ones in its corners. A camera finds it by those.
        let last = squares.side() - 1;
        for (x, y) in [(0, 0), (last, 0), (0, last)] {
            assert!(squares.is_dark(x, y));
        }
        assert!(!squares.is_dark(-1, 0) && !squares.is_dark(0, last + 1));
        // Nobody has such addresses, but then it only gets larger.
        let long = vec![Address::new("x".repeat(250), 1); 4];
        let invitation = Invitation::new(Code::random().unwrap(), long);
        assert!(invitation.squares().is_some());
    }
}
