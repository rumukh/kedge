//! The code with which two devices get to know each other.
//!
//! For a few minutes, only the two of them know it. Both make the same two key pairs from it, one
//! for each side. So they can use the same handshake as always, although neither knows the real key
//! of the other one yet. Whoever is in between has neither of the two.
//!
//! The code has 75 random bits. An attacker who gets one side to answer could try out codes on their
//! own computers, but nobody has enough of those to find it within the minutes for which it's good.

use std::{fmt, io, str::FromStr};

use aws_lc_rs::{hkdf, rand};

use super::{key::DeviceKey, letters};

/// In letters. The last one is there to notice typos.
const LENGTH: usize = 16;

/// Each letter as a number below 32.
#[derive(Clone, PartialEq, Eq)]
pub struct Code([u8; LENGTH]);

/// What both sides use while they're pairing.
pub struct PairingKeys {
    pub host: DeviceKey,
    pub device: DeviceKey,
}

impl Code {
    pub fn random() -> io::Result<Self> {
        let mut letters = [0; LENGTH];
        rand::fill(&mut letters).map_err(|_| io::Error::other("there are no random numbers"))?;
        for letter in &mut letters {
            *letter &= 31;
        }
        letters[LENGTH - 1] = check(&letters);
        Ok(Self(letters))
    }

    pub fn keys(&self) -> io::Result<PairingKeys> {
        let secret = hkdf::Salt::new(hkdf::HKDF_SHA256, b"sepulkit pairing 1").extract(&self.0);
        let key = |side: &[u8]| {
            let mut seed = [0; 32];
            let side = [side];
            let expanded = secret.expand(&side, hkdf::HKDF_SHA256);
            let filled = expanded.and_then(|expanded| expanded.fill(&mut seed));
            filled.map_err(|_| io::Error::other("couldn't use the code"))?;
            DeviceKey::from_seed(&seed)
        };
        Ok(PairingKeys {
            host: key(b"host")?,
            device: key(b"device")?,
        })
    }
}

/// Changes with every single letter, and with nearly every pair of neighbours that are swapped.
fn check(letters: &[u8; LENGTH]) -> u8 {
    let weighted = letters[..LENGTH - 1].iter().zip((1_u8..).step_by(2));
    weighted.fold(0_u8, |sum, (letter, weight)| {
        sum.wrapping_add(letter.wrapping_mul(weight))
    }) & 31
}

/// `K7QF-3M9T-XW2B-8HNC`
impl fmt::Display for Code {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (index, number) in self.0.iter().enumerate() {
            if index > 0 && index % 4 == 0 {
                formatter.write_str("-")?;
            }
            let letter = letters::letter(*number).to_ascii_uppercase();
            write!(formatter, "{letter}")?;
        }
        Ok(())
    }
}

/// It's a secret for as long as it's good, and it shouldn't get into a log.
impl fmt::Debug for Code {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("Code(…)")
    }
}

/// The error is for the user.
impl FromStr for Code {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, String> {
        let letters = text.chars().filter(|c| !c.is_whitespace() && *c != '-');
        let numbers = letters.map(|c| {
            letters::number(c).ok_or_else(|| {
                let c = c.escape_debug();
                format!("There's no \"{c}\" in a code. It has {LENGTH} letters and digits.")
            })
        });
        let numbers = numbers.collect::<Result<Vec<u8>, String>>()?;
        let numbers: [u8; LENGTH] = numbers.as_slice().try_into().map_err(|_| {
            format!(
                "A code has {LENGTH} letters and digits, and this one has {}.",
                numbers.len()
            )
        })?;
        match check(&numbers) == numbers[LENGTH - 1] {
            true => Ok(Self(numbers)),
            false => Err("There's a typo in the code.".into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_code_can_be_typed_carelessly() {
        let code = Code([0, 1, 17, 26, 3, 20, 9, 25, 29, 28, 2, 11, 8, 16, 21, 0]);
        let mut whole = code.0;
        whole[LENGTH - 1] = check(&whole);
        let code = Code(whole);
        let text = code.to_string();
        assert_eq!(&text[..15], "01HT-3M9S-XW2B-");
        for typed in [
            text.clone(),
            text.to_lowercase(),
            text.replace('-', " "),
            text.replace('-', "").replace('0', "O").replace('1', "l"),
            format!(" {text}\n"),
        ] {
            assert_eq!(typed.parse().as_ref(), Ok(&code), "{typed}");
        }
        assert_eq!(format!("{code:?}"), "Code(…)");
    }

    #[test]
    fn a_typo_is_noticed_before_anyone_is_asked() {
        for _ in 0..50 {
            let code = Code::random().unwrap();
            let text = code.to_string();
            for (at, right) in text.char_indices().filter(|(_, c)| *c != '-') {
                for wrong in "0123456789ABCDEFGHJKMNPQRSTVWXYZ".chars() {
                    let mut typed = text.clone();
                    typed.replace_range(at..=at, wrong.encode_utf8(&mut [0; 4]));
                    assert_eq!(typed.parse::<Code>().is_ok(), wrong == right, "{typed}");
                }
            }
            let problem = text[..14].parse::<Code>().unwrap_err();
            assert!(problem.ends_with("this one has 12."), "{problem}");
        }
        let problem = "K7QF-3U9T-XW2B-8HNC".parse::<Code>().unwrap_err();
        assert!(problem.starts_with("There's no \"U\""), "{problem}");
    }

    #[test]
    fn both_sides_make_the_same_keys() {
        let code = Code::random().unwrap();
        let keys = |code: &Code| {
            let keys = code.keys().unwrap();
            [keys.host.public(), keys.device.public()]
        };
        let [host, device] = keys(&code);
        assert_ne!(host, device);
        assert_eq!(keys(&code.to_string().parse().unwrap()), [host, device]);
        assert_ne!(keys(&Code::random().unwrap()), [host, device]);
        // Two versions of Sepulkit have to agree, too.
        let fixed: Code = "0000-0000-0000-0000".parse().unwrap();
        let ids = keys(&fixed).map(|key| key.id().to_string());
        assert_eq!(
            ids,
            ["te2nzxryabf747bc9cg92ze7n0", "37dvtwr61yj17xty74xn3qnwe0"]
        );
    }
}
