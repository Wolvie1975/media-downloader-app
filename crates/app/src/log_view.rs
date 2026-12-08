//! The Log tab. (The reader itself arrives with the error log; for now it opens the tab.)

use std::rc::Rc;

use ferry_core::transfer::JobId;
use slint::ComponentHandle;

use crate::app::App;
use crate::{Log, Queue};

pub fn wire(_app: &Rc<App>) {}

impl App {
    pub fn show_job_in_log(self: &Rc<Self>, id: JobId) {
        self.ui.global::<Log>().set_search(format!("id={id}").into());
        self.ui.global::<Queue>().set_tab(3);
    }
}
