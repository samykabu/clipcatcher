//! Replace the session-owned service without invalidating an in-flight command's borrow.
use std::{
    ops::Deref,
    sync::{Arc, Mutex},
};
use tauri::{
    ipc::{CommandArg, CommandItem, InvokeError},
    Manager, Runtime,
};

pub(crate) struct Slot<T>(Mutex<Option<Arc<T>>>);
impl<T> Default for Slot<T> {
    fn default() -> Self {
        Self(Mutex::new(None))
    }
}
impl<T> Slot<T> {
    pub fn set(&self, value: T) {
        *self.0.lock().unwrap() = Some(Arc::new(value));
    }
    pub fn take(&self) -> Option<Arc<T>> {
        self.0.lock().unwrap().take()
    }
    fn current(&self) -> Option<Current<T>> {
        self.0.lock().ok()?.clone().map(Current)
    }
}
pub struct Current<T>(Arc<T>);
impl<T> Deref for Current<T> {
    type Target = T;
    fn deref(&self) -> &T {
        &self.0
    }
}
impl<T: Send + Sync + 'static> Current<T> {
    pub(crate) fn get(app: &tauri::AppHandle) -> Option<Self> {
        app.try_state::<Slot<T>>()?.current()
    }
}
impl<'a, T: Send + Sync + 'static, R: Runtime> CommandArg<'a, R> for Current<T> {
    fn from_command(item: CommandItem<'a, R>) -> Result<Self, InvokeError> {
        tauri::State::<Slot<T>>::from_command(item)?
            .current()
            .ok_or_else(|| InvokeError::from(crate::privacy::locked()))
    }
}
