//! Writes a [FlatBuffer](https://flatbuffers.dev/internals/), as far as Windows wants one: tables with texts, lists and
//! a few numbers.

/// What's in a field of a table.
pub enum Value {
    Byte(u8),
    /// Two numbers right behind each other.
    Pair(u16, u16),
    Long(u64),
    Text(String),
    Table(Fields),
    /// Each of them is a text or a table.
    List(Vec<Value>),
}

/// By their places in the table. Whatever is missing has its usual value.
pub type Fields = Vec<Option<Value>>;

/// What a table leads to comes behind it, because the numbers that say how far it is can't be negative.
pub fn write(kind: [u8; 4], fields: &Fields) -> Vec<u8> {
    let mut buffer = Buffer(vec![0; 4]);
    buffer.0.extend(kind);
    let table = buffer.table(fields);
    buffer.lead(0, table);
    buffer.0
}

struct Buffer(Vec<u8>);

impl Value {
    /// How many bytes it takes in its table. It has to start at a multiple of the second number.
    fn size(&self) -> (usize, usize) {
        match self {
            Self::Byte(_) => (1, 1),
            Self::Pair(..) => (4, 2),
            Self::Long(_) => (8, 8),
            Self::Text(_) | Self::Table(_) | Self::List(_) => (4, 4),
        }
    }
}

impl Buffer {
    /// Everything starts at a multiple of its size. Returns where that is.
    fn align(&mut self, size: usize) -> usize {
        self.0.resize(self.0.len().next_multiple_of(size), 0);
        self.0.len()
    }

    fn put(&mut self, at: usize, bytes: &[u8]) {
        self.0[at..at + bytes.len()].copy_from_slice(bytes);
    }

    fn lead(&mut self, from: usize, to: usize) {
        self.put(from, &((to - from) as u32).to_le_bytes());
    }

    /// Before the table, there's a list of where its fields are in there. The table begins with how far back that is.
    fn table(&mut self, fields: &Fields) -> usize {
        let mut length = 4_usize;
        let places: Vec<_> = fields
            .iter()
            .map(|field| {
                let (size, align) = field.as_ref()?.size();
                let place = length.next_multiple_of(align);
                length = place + size;
                Some(place)
            })
            .collect();

        let list = self.align(2);
        let head = [4 + 2 * places.len(), length];
        let numbers = head
            .into_iter()
            .chain(places.iter().map(|it| it.unwrap_or(0)));
        self.0
            .extend(numbers.flat_map(|it| (it as u16).to_le_bytes()));

        let table = self.align(8);
        self.0.resize(table + length, 0);
        self.put(table, &((table - list) as i32).to_le_bytes());
        for (place, field) in places.iter().zip(fields) {
            let (Some(place), Some(value)) = (place, field) else {
                continue;
            };
            self.value(table + place, value);
        }
        table
    }

    /// What doesn't fit there comes behind everything else.
    fn value(&mut self, at: usize, value: &Value) {
        let to = match value {
            Value::Byte(number) => return self.put(at, &[*number]),
            Value::Pair(first, second) => {
                self.put(at, &first.to_le_bytes());
                return self.put(at + 2, &second.to_le_bytes());
            }
            Value::Long(number) => return self.put(at, &number.to_le_bytes()),
            Value::Text(text) => self.text(text),
            Value::Table(fields) => self.table(fields),
            Value::List(all) => self.list(all),
        };
        self.lead(at, to);
    }

    fn text(&mut self, text: &str) -> usize {
        let at = self.align(4);
        self.0.extend((text.len() as u32).to_le_bytes());
        self.0.extend(text.as_bytes());
        // It isn't in the length, but it has to be there.
        self.0.push(0);
        at
    }

    fn list(&mut self, all: &[Value]) -> usize {
        let at = self.align(4);
        self.0.extend((all.len() as u32).to_le_bytes());
        let first = self.0.len();
        self.0.resize(first + 4 * all.len(), 0);
        for (index, value) in all.iter().enumerate() {
            self.value(first + 4 * index, value);
        }
        at
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Reads it as others do, and knows nothing about how it was written.
    struct Reader<'a>(&'a [u8]);

    impl Reader<'_> {
        fn number(&self, at: usize, size: usize) -> usize {
            assert!(at.is_multiple_of(size), "{at} isn't a multiple of {size}");
            let mut bytes = [0; 8];
            bytes[..size].copy_from_slice(&self.0[at..at + size]);
            usize::from_le_bytes(bytes)
        }

        fn follow(&self, at: usize) -> usize {
            at + self.number(at, 4)
        }

        /// Where a field is, if it's there.
        fn field(&self, table: usize, index: usize) -> Option<usize> {
            let list = table - self.number(table, 4);
            let place = 4 + 2 * index;
            if place >= self.number(list, 2) {
                return None;
            }
            let offset = self.number(list + place, 2);
            assert!(offset < self.number(list + 2, 2), "it isn't in the table");
            (offset != 0).then_some(table + offset)
        }

        fn text(&self, at: usize) -> &str {
            let (from, length) = (at + 4, self.number(at, 4));
            assert_eq!(self.0[from + length], 0);
            str::from_utf8(&self.0[from..from + length]).unwrap()
        }

        fn list(&self, at: usize) -> Vec<usize> {
            let places = (0..self.number(at, 4)).map(|index| at + 4 + 4 * index);
            places.map(|at| self.follow(at)).collect()
        }

        fn texts(&self, at: usize) -> Vec<&str> {
            self.list(at).into_iter().map(|at| self.text(at)).collect()
        }
    }

    #[test]
    fn others_can_read_it() {
        let texts = ["", "a", "C:\\Jürgen", "1234"];
        let list = |texts: &[&str]| {
            let texts = texts.iter().map(|it| Value::Text((*it).into()));
            Some(Value::List(texts.collect()))
        };
        // Each length of the first text moves everything behind it.
        for length in 0..9 {
            let first = "x".repeat(length);
            let bytes = write(
                *b"TEST",
                &vec![
                    Some(Value::Pair(1, 2)),
                    Some(Value::Text(first.clone())),
                    None,
                    Some(Value::Byte(7)),
                    Some(Value::Long(1 << 40)),
                    list(&texts),
                    list(&[]),
                    Some(Value::Table(vec![
                        None,
                        Some(Value::Table(vec![Some(Value::Byte(3))])),
                    ])),
                    None,
                    Some(Value::List(vec![
                        Value::Table(vec![Some(Value::Text("b".into()))]),
                        Value::Table(vec![None, Some(Value::Byte(4))]),
                    ])),
                ],
            );
            assert_eq!(&bytes[4..8], b"TEST");
            let reader = Reader(&bytes);
            let table = reader.follow(0);
            let field = |index| reader.field(table, index).unwrap();
            assert_eq!(reader.number(field(0), 2), 1);
            assert_eq!(reader.number(field(0) + 2, 2), 2);
            assert_eq!(reader.text(reader.follow(field(1))), first);
            assert_eq!(reader.field(table, 2), None);
            assert_eq!(reader.number(field(3), 1), 7);
            assert_eq!(reader.number(field(4), 8), 1 << 40);
            assert_eq!(reader.texts(reader.follow(field(5))), texts);
            assert!(reader.texts(reader.follow(field(6))).is_empty());
            let outer = reader.follow(field(7));
            assert_eq!(reader.field(outer, 0), None);
            let inner = reader.follow(reader.field(outer, 1).unwrap());
            assert_eq!(reader.number(reader.field(inner, 0).unwrap(), 1), 3);
            assert_eq!(reader.field(table, 8), None);
            let [first, second] = *reader.list(reader.follow(field(9))) else {
                panic!("there are two");
            };
            let text = reader.field(first, 0).unwrap();
            assert_eq!(reader.text(reader.follow(text)), "b");
            assert_eq!(reader.number(reader.field(second, 1).unwrap(), 1), 4);
            assert_eq!(reader.field(table, 10), None);
        }
    }
}
