//! Native, acknowledged typing. DOM inspection only locates and checks the field;
//! all value changes go through Servo keyboard input, even with site scripts off.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};

use cyberdog_core::{FormFillResult, FormFillTask};
use servo::{
    Code, InputEvent, InputEventId, JSValue, Key, KeyState, KeyboardEvent, Location, Modifiers,
    NamedKey, WebView,
};

#[derive(Default)]
pub(crate) struct Typer(RefCell<Option<Operation>>);

enum Step {
    Check,
    Send,
}

struct Operation {
    task: FormFillTask,
    token: u64,
    keys: VecDeque<(Key, Code, Modifiers)>,
    pending: Option<InputEventId>,
    next: Option<Step>,
    current: Rc<dyn Fn() -> bool>,
}

impl Typer {
    pub(crate) fn active(&self) -> bool {
        self.0
            .borrow()
            .as_ref()
            .is_some_and(|op| !op.task.cancelled.load(Ordering::SeqCst))
    }

    pub(crate) fn start(
        self: &Rc<Self>,
        view: &WebView,
        task: FormFillTask,
        current: Rc<dyn Fn() -> bool>,
    ) {
        if self
            .0
            .borrow()
            .as_ref()
            .is_some_and(|op| !op.task.cancelled.load(Ordering::SeqCst))
        {
            let _ = task.reply.send(Err(
                "Another form fill is already running in this tab".into()
            ));
            return;
        }
        if task.cancelled.load(Ordering::SeqCst) || !current() {
            let _ = task
                .reply
                .send(Err("Document changed or is still loading".into()));
            return;
        }
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let token = NEXT.fetch_add(1, Ordering::Relaxed);
        let command = if cfg!(target_os = "macos") {
            Modifiers::META
        } else {
            Modifiers::CONTROL
        };
        let mut keys = VecDeque::from([
            (Key::Character("a".into()), Code::KeyA, command),
            (
                Key::Named(NamedKey::Backspace),
                Code::Backspace,
                Modifiers::empty(),
            ),
        ]);
        keys.extend(task.fill.text.chars().map(|ch| {
            (
                Key::Character(ch.to_string()),
                Code::Unidentified,
                Modifiers::empty(),
            )
        }));
        let prepare = format!(
            "({PREPARE})({}, {token})",
            serde_json::to_string(&task.fill.selector).unwrap()
        );
        *self.0.borrow_mut() = Some(Operation {
            task,
            token,
            keys,
            pending: None,
            next: None,
            current,
        });
        view.set_focused(true);
        let weak = Rc::downgrade(self);
        view.evaluate_javascript(prepare, move |result| {
            let Some(typer) = weak.upgrade() else {
                return;
            };
            if !typer.is_current(token) {
                return;
            }
            match result {
                Ok(JSValue::String(message)) if message == "ok" => typer.queue(token, Step::Check),
                Ok(JSValue::String(message)) => typer.cancel(&message),
                _ => typer.cancel("Could not focus the requested form field"),
            }
        });
    }

    fn queue(&self, token: u64, step: Step) {
        if let Some(op) = self.0.borrow_mut().as_mut().filter(|op| op.token == token) {
            op.next = Some(step);
        }
    }

    /// Run outside Servo callbacks: its JavaScript evaluator is already borrowed
    /// while delivering evaluation results, so callbacks only enqueue work.
    pub(crate) fn pump(self: &Rc<Self>, view: &WebView) {
        let work = {
            let mut state = self.0.borrow_mut();
            state
                .as_mut()
                .and_then(|op| op.next.take().map(|step| (op.token, step)))
        };
        match work {
            Some((token, Step::Check)) => self.check(view, token),
            Some((token, Step::Send)) => self.send_next(view, token),
            None => {}
        }
    }

    pub(crate) fn cancel(&self, reason: &str) {
        if let Some(op) = self.0.borrow_mut().take() {
            op.task.cancelled.store(true, Ordering::SeqCst);
            let _ = op.task.reply.send(Err(reason.to_owned()));
        }
    }

    fn is_current(&self, token: u64) -> bool {
        let state = self.0.borrow();
        state.as_ref().is_some_and(|op| op.token == token)
    }

    fn check(self: &Rc<Self>, view: &WebView, token: u64) {
        let script = {
            let state = self.0.borrow();
            let Some(op) = state.as_ref().filter(|op| op.token == token) else {
                return;
            };
            if op.task.cancelled.load(Ordering::SeqCst) || !(op.current)() {
                drop(state);
                self.cancel(
                    "Typing interrupted: document or active tab changed; partial text may remain",
                );
                return;
            }
            let expected = if op.keys.is_empty() {
                serde_json::to_string(&op.task.fill.text).unwrap()
            } else {
                "null".into()
            };
            format!("({CHECK})({token}, {expected})")
        };
        let weak = Rc::downgrade(self);
        view.evaluate_javascript(script, move |result| {
            let Some(typer) = weak.upgrade() else {
                return;
            };
            if !typer.is_current(token) {
                return;
            }
            match result {
                Ok(JSValue::String(message)) if message == "ok" => typer.queue(token, Step::Send),
                Ok(JSValue::String(message)) => typer.cancel(&message),
                _ => typer.cancel("Could not verify the form field; partial text may remain"),
            }
        });
    }

    fn send_next(&self, view: &WebView, token: u64) {
        let mut state = self.0.borrow_mut();
        let Some(op) = state.as_mut().filter(|op| op.token == token) else {
            return;
        };
        if op.task.cancelled.load(Ordering::SeqCst) || !(op.current)() {
            drop(state);
            self.cancel(
                "Typing interrupted: document or active tab changed; partial text may remain",
            );
            return;
        }
        let Some((key, code, modifiers)) = op.keys.pop_front() else {
            let op = state.take().unwrap();
            let _ = op.task.reply.send(Ok(FormFillResult {
                tab_id: op.task.tab_id,
                generation: op.task.fill.generation,
                characters: op.task.fill.text.chars().count(),
                submission_requested: false,
            }));
            return;
        };
        for key_state in [KeyState::Down, KeyState::Up] {
            let id =
                view.notify_input_event(InputEvent::Keyboard(KeyboardEvent::new_without_event(
                    key_state,
                    key.clone(),
                    code,
                    Location::Standard,
                    modifiers,
                    false,
                    false,
                )));
            op.pending = Some(id);
        }
    }

    pub(crate) fn input_handled(self: &Rc<Self>, _: &WebView, id: InputEventId) {
        let token = {
            let mut state = self.0.borrow_mut();
            let Some(op) = state.as_mut() else {
                return;
            };
            if op.pending != Some(id) {
                return;
            }
            op.pending = None;
            op.token
        };
        self.queue(token, Step::Check);
    }
}

impl Drop for Typer {
    fn drop(&mut self) {
        self.cancel("The tab closed during typing; partial text may remain");
    }
}

const PREPARE: &str = r#"(selector,token)=>{
    let matches;try{matches=document.querySelectorAll(selector)}catch(_){return 'Invalid CSS selector'}
    if(matches.length!==1)return 'Selector must match exactly one field';
    const target=matches[0];
    if(!(target instanceof HTMLTextAreaElement)&&!(target instanceof HTMLInputElement&&['text','search','email','url','tel','password'].includes(target.type)))return 'Target must be a text input or textarea';
    if(target.matches(':disabled')||target.readOnly||target.closest('[inert]'))return 'Field is disabled, read-only or inert';
    const style=getComputedStyle(target),rect=target.getBoundingClientRect();
    if(!target.getClientRects().length||rect.width<=0||rect.height<=0||style.visibility!=='visible'||style.opacity==='0')return 'Field is hidden';
    target.scrollIntoView({block:'center',inline:'nearest'});target.focus();
    if(document.activeElement!==target)return 'Field could not receive focus';
    window.__cyberdogFormFill={token,target,url:location.href};
    return 'ok';
}"#;

const CHECK: &str = r#"(token,expected)=>{
    const state=window.__cyberdogFormFill,target=state?.target;
    if(!state||state.token!==token||state.url!==location.href||!target?.isConnected||document.activeElement!==target)return 'Typing interrupted: page or focused field changed; partial text may remain';
    if(target.matches(':disabled')||target.readOnly||target.closest('[inert]'))return 'Field stopped accepting input; partial text may remain';
    if(expected!==null){
        delete window.__cyberdogFormFill;
        if(target.value!==expected)return 'Field rejected or transformed the entered text';
    }
    return 'ok';
}"#;
