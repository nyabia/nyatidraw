use std::{
    cell::{Ref, RefCell},
    rc::Rc,
};

pub(crate) struct StateOwner {
    changed: Rc<dyn Fn()>,
}

impl StateOwner {
    pub fn new(changed: Rc<dyn Fn()>) -> Self {
        Self { changed }
    }

    pub fn field<T>(&self, value: T) -> Signal<T> {
        Signal {
            value: RefCell::new(value),
            changed: self.changed.clone(),
        }
    }
}

pub struct Signal<T> {
    value: RefCell<T>,
    changed: Rc<dyn Fn()>,
}

impl<T> Signal<T> {
    pub fn peek(&self) -> Ref<'_, T> {
        self.value.borrow()
    }

    pub fn set(&self, value: T) {
        *self.value.borrow_mut() = value;
        (self.changed)();
    }
}

impl Signal<u64> {
    pub fn increment(&self) {
        *self.value.borrow_mut() += 1;
        (self.changed)();
    }
}
