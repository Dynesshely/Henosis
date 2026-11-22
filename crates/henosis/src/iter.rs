//! 惰性迭代器（见 docs/stdlib/core/iter.md）。
//!
//! `Iter` 是一串**变换步骤**，只有在消费（`to(.list)` / `fold` / `for`）时才真正求值。
//! 源只有两种：有限列表与无限重复值。

use crate::value::Value;

#[derive(Debug, Clone, PartialEq)]
pub enum Source {
    List(Vec<Value>),
    Repeat(Value),
}

#[derive(Debug, Clone, PartialEq)]
pub enum Step {
    Map(usize),
    Filter(usize),
    TakeWhile(usize),
    Take(usize),
    Skip(usize),
    Chunk(usize),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Iter {
    pub source: Source,
    pub steps: Vec<Step>,
}

impl Iter {
    pub fn from_list(items: Vec<Value>) -> Self {
        Iter { source: Source::List(items), steps: Vec::new() }
    }

    pub fn repeat(value: Value) -> Self {
        Iter { source: Source::Repeat(value), steps: Vec::new() }
    }

    pub fn with_step(mut self, step: Step) -> Self {
        self.steps.push(step);
        self
    }

    /// 逐个取出元素；`apply` 负责调用闭包，出错时中止。
    pub fn drain<F>(&self, mut apply: F) -> Result<Vec<Value>, String>
    where
        F: FnMut(usize, Value) -> Result<Value, String>,
    {
        let mut out: Vec<Value> = Vec::new();
        let mut pending: Vec<Value> = Vec::new();
        let mut index = 0usize;
        let mut taken = 0usize;
        let mut skipped = 0usize;

        loop {
            let next = match &self.source {
                Source::List(items) => items.get(index).cloned(),
                Source::Repeat(value) => Some(value.clone()),
            };
            let Some(mut value) = next else { break };
            index += 1;

            let mut keep = true;
            let mut stop = false;
            for step in &self.steps {
                match step {
                    Step::Skip(n) => {
                        if skipped < *n {
                            skipped += 1;
                            keep = false;
                        }
                    }
                    Step::Take(n) => {
                        if taken >= *n {
                            stop = true;
                            break;
                        }
                    }
                    Step::Map(closure) => {
                        value = apply(*closure, value)?;
                    }
                    Step::Filter(closure) => {
                        let verdict = apply(*closure, value.clone())?;
                        if verdict.truthy() != Some(true) {
                            keep = false;
                            break;
                        }
                    }
                    Step::TakeWhile(closure) => {
                        let verdict = apply(*closure, value.clone())?;
                        if verdict.truthy() != Some(true) {
                            stop = true;
                            break;
                        }
                    }
                    Step::Chunk(size) => {
                        pending.push(value.clone());
                        if pending.len() == *size {
                            out.push(Value::list(std::mem::take(&mut pending)));
                        }
                        keep = false;
                        break;
                    }
                }
            }
            if stop {
                break;
            }
            if keep {
                taken += 1;
                out.push(value);
            }
        }
        if !pending.is_empty() {
            out.push(Value::list(pending));
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn collect_plain(iter: &Iter) -> Vec<Value> {
        iter.drain(|_, v| Ok(v)).unwrap()
    }

    #[test]
    fn skip_then_take() {
        let iter = Iter::from_list(vec![Value::Int(1), Value::Int(2), Value::Int(3)])
            .with_step(Step::Skip(1))
            .with_step(Step::Take(1));
        assert_eq!(collect_plain(&iter), vec![Value::Int(2)]);
    }

    #[test]
    fn repeat_is_bounded_by_take() {
        let iter = Iter::repeat(Value::Int(7)).with_step(Step::Take(3));
        assert_eq!(collect_plain(&iter), vec![Value::Int(7), Value::Int(7), Value::Int(7)]);
    }

    #[test]
    fn chunk_groups_items() {
        let items = vec![Value::Int(1), Value::Int(2), Value::Int(3), Value::Int(4), Value::Int(5)];
        let iter = Iter::from_list(items).with_step(Step::Chunk(2));
        assert_eq!(collect_plain(&iter).len(), 3);
    }
}
