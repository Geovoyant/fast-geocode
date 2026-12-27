#[derive(Default)]
pub(crate) struct Unions(pub(crate) Vec<usize>);

impl Unions {
    pub(crate) fn add(&mut self) -> usize {
        let id = self.0.len();
        self.0.push(id);
        id
    }

    pub(crate) fn root(&mut self, mut id: usize) -> usize {
        while id != self.0[id] {
            self.0[id] = self.0[self.0[id]];
            id = self.0[id];
        }
        id
    }

    pub(crate) fn connect(&mut self, a: usize, b: usize) {
        let (a, b) = (self.root(a), self.root(b));
        self.0[a.max(b)] = a.min(b);
    }

    pub(crate) fn roots(&self) -> usize {
        self.0
            .iter()
            .enumerate()
            .filter(|&(index, root)| index == *root)
            .count()
    }
}
