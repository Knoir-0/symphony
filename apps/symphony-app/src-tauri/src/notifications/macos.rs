//! macOS native `UNUserNotificationCenter` notification bridge (pure-Rust `objc2`).
//!
//! Features:
//! - Registers notification categories with `Approve once` (`AuthenticationRequired`),
//!   `Deny` (`AuthenticationRequired | Destructive`), and `Mark read` inline actions.
//! - Uses `hiddenPreviewsBodyPlaceholder` so macOS lock-screen "Show Previews" redaction is clean.
//! - Programmatically withdraws delivered notifications via `removeDeliveredNotificationsWithIdentifiers`.
//! - Detects unbundled dev runs (`CFBundleIdentifier == None`) gracefully without panicking.

use std::process::Command;
use std::sync::{mpsc, OnceLock};
use std::time::Duration;

use block2::{DynBlock, RcBlock};
use objc2::rc::Retained;
use objc2::runtime::{Bool, ProtocolObject};
use objc2::{define_class, msg_send, AnyThread};
use objc2_foundation::{
    NSArray, NSBundle, NSDictionary, NSError, NSObject, NSObjectProtocol, NSSet, NSString,
};
use objc2_user_notifications::{
    UNAuthorizationOptions, UNAuthorizationStatus, UNMutableNotificationContent, UNNotification,
    UNNotificationAction, UNNotificationActionOptions, UNNotificationCategory,
    UNNotificationCategoryOptions, UNNotificationDefaultActionIdentifier,
    UNNotificationPresentationOptions, UNNotificationRequest, UNNotificationResponse,
    UNNotificationSettings, UNNotificationSound, UNUserNotificationCenter,
    UNUserNotificationCenterDelegate,
};

use super::{
    dispatch_platform_interaction, NotificationInteraction, NotificationNavigationTarget,
    NotificationPermissionState, OsNotificationPayload, PlatformNotificationBackend,
    ACTION_APPROVE_ONCE, ACTION_DEFAULT_TAP, ACTION_DENY, ACTION_MARK_READ,
};

const CAT_APPROVAL: &str = "SYMPHONY_APPROVAL";
const CAT_THREAD: &str = "SYMPHONY_THREAD";
const CAT_INFO: &str = "SYMPHONY_INFO";

const USERINFO_NAV_JSON: &str = "symphony_nav_json";
const USERINFO_APPROVAL_ID: &str = "symphony_approval_id";
const USERINFO_GOAL_ID: &str = "symphony_goal_id";

struct DelegateIvars;

define_class!(
    #[unsafe(super(NSObject))]
    #[name = "SymphonyUserNotificationDelegate"]
    #[ivars = DelegateIvars]
    struct SymphonyNotificationDelegate;

    unsafe impl NSObjectProtocol for SymphonyNotificationDelegate {}

    unsafe impl UNUserNotificationCenterDelegate for SymphonyNotificationDelegate {
        #[unsafe(method(userNotificationCenter:willPresentNotification:withCompletionHandler:))]
        fn will_present_notification(
            &self,
            _center: &UNUserNotificationCenter,
            _notification: &UNNotification,
            completion_handler: &DynBlock<dyn Fn(UNNotificationPresentationOptions)>,
        ) {
            let opts = UNNotificationPresentationOptions::Banner
                | UNNotificationPresentationOptions::List
                | UNNotificationPresentationOptions::Sound;
            completion_handler.call((opts,));
        }

        #[unsafe(method(userNotificationCenter:didReceiveNotificationResponse:withCompletionHandler:))]
        fn did_receive_response(
            &self,
            _center: &UNUserNotificationCenter,
            response: &UNNotificationResponse,
            completion_handler: &DynBlock<dyn Fn()>,
        ) {
            let action_ns = response.actionIdentifier();
            let raw_action = action_ns.to_string();
            let default_id = unsafe { UNNotificationDefaultActionIdentifier }.to_string();
            let action_id = if raw_action == default_id {
                ACTION_DEFAULT_TAP.to_string()
            } else {
                raw_action
            };

            let req = response.notification().request();
            let key = req.identifier().to_string();
            let user_info = req.content().userInfo();

            let nav_str = get_userinfo_string(&user_info, USERINFO_NAV_JSON);
            let navigation = nav_str
                .as_deref()
                .and_then(|s| serde_json::from_str::<NotificationNavigationTarget>(s).ok());
            let approval_id = get_userinfo_string(&user_info, USERINFO_APPROVAL_ID);
            let goal_id = get_userinfo_string(&user_info, USERINFO_GOAL_ID);

            dispatch_platform_interaction(NotificationInteraction {
                key,
                action_id,
                navigation,
                approval_id,
                goal_id,
            });

            completion_handler.call(());
        }
    }
);

impl SymphonyNotificationDelegate {
    fn new() -> Retained<Self> {
        let this = Self::alloc().set_ivars(DelegateIvars);
        unsafe { msg_send![super(this), init] }
    }
}

fn get_userinfo_string(
    dict: &NSDictionary<objc2::runtime::AnyObject, objc2::runtime::AnyObject>,
    key: &str,
) -> Option<String> {
    let ns_key = NSString::from_str(key);
    let key_obj: &objc2::runtime::AnyObject =
        unsafe { &*(Retained::as_ptr(&ns_key) as *const objc2::runtime::AnyObject) };
    let val = dict.objectForKey(key_obj)?;
    let s: Option<Retained<NSString>> = val.downcast::<NSString>().ok();
    s.map(|ns| ns.to_string()).filter(|s| !s.is_empty())
}

fn has_app_bundle_identifier() -> bool {
    let bundle = NSBundle::mainBundle();
    bundle
        .bundleIdentifier()
        .map(|id| !id.to_string().trim().is_empty())
        .unwrap_or(false)
}

// Keep the delegate alive for the lifetime of the process.
struct SendSyncDelegate(Retained<SymphonyNotificationDelegate>);
unsafe impl Send for SendSyncDelegate {}
unsafe impl Sync for SendSyncDelegate {}

static DELEGATE_HOLDER: OnceLock<SendSyncDelegate> = OnceLock::new();

pub(crate) struct MacosNotificationBackend {
    bundled: bool,
}

impl MacosNotificationBackend {
    pub(crate) fn new() -> Self {
        let bundled = has_app_bundle_identifier();
        if bundled {
            Self::setup_center();
        }
        Self { bundled }
    }

    fn setup_center() {
        let center = UNUserNotificationCenter::currentNotificationCenter();
        let delegate_holder =
            DELEGATE_HOLDER.get_or_init(|| SendSyncDelegate(SymphonyNotificationDelegate::new()));
        let proto = ProtocolObject::from_ref(&*delegate_holder.0);
        center.setDelegate(Some(proto));

        // 1. Approval category: Approve once (auth required) + Deny (auth required + destructive)
        let approve_action = UNNotificationAction::actionWithIdentifier_title_options(
            &NSString::from_str(ACTION_APPROVE_ONCE),
            &NSString::from_str("Approve once"),
            UNNotificationActionOptions::AuthenticationRequired,
        );
        let deny_action = UNNotificationAction::actionWithIdentifier_title_options(
            &NSString::from_str(ACTION_DENY),
            &NSString::from_str("Deny"),
            UNNotificationActionOptions::AuthenticationRequired
                | UNNotificationActionOptions::Destructive,
        );
        let approval_actions = NSArray::from_retained_slice(&[approve_action, deny_action]);
        let empty_intents: Retained<NSArray<NSString>> = NSArray::new();
        let cat_approval = UNNotificationCategory::categoryWithIdentifier_actions_intentIdentifiers_hiddenPreviewsBodyPlaceholder_options(
            &NSString::from_str(CAT_APPROVAL),
            &approval_actions,
            &empty_intents,
            &NSString::from_str("Action needed"),
            UNNotificationCategoryOptions::empty(),
        );

        // 2. Thread category (chat turns & automation runs): Mark read
        let mark_read_action = UNNotificationAction::actionWithIdentifier_title_options(
            &NSString::from_str(ACTION_MARK_READ),
            &NSString::from_str("Mark read"),
            UNNotificationActionOptions::empty(),
        );
        let thread_actions = NSArray::from_retained_slice(&[mark_read_action]);
        let cat_thread = UNNotificationCategory::categoryWithIdentifier_actions_intentIdentifiers_hiddenPreviewsBodyPlaceholder_options(
            &NSString::from_str(CAT_THREAD),
            &thread_actions,
            &empty_intents,
            &NSString::from_str("New update"),
            UNNotificationCategoryOptions::empty(),
        );

        // 3. Info category (questions, downloads, test)
        let empty_actions: Retained<NSArray<UNNotificationAction>> = NSArray::new();
        let cat_info = UNNotificationCategory::categoryWithIdentifier_actions_intentIdentifiers_hiddenPreviewsBodyPlaceholder_options(
            &NSString::from_str(CAT_INFO),
            &empty_actions,
            &empty_intents,
            &NSString::from_str("Update from Symphony"),
            UNNotificationCategoryOptions::empty(),
        );

        let categories = NSSet::from_retained_slice(&[cat_approval, cat_thread, cat_info]);
        center.setNotificationCategories(&categories);
    }
}

impl PlatformNotificationBackend for MacosNotificationBackend {
    fn permission_state(&self) -> NotificationPermissionState {
        if !self.bundled {
            return NotificationPermissionState::Unsupported;
        }
        let center = UNUserNotificationCenter::currentNotificationCenter();
        let (tx, rx) = mpsc::channel::<NotificationPermissionState>();
        let block = RcBlock::new(move |settings: std::ptr::NonNull<UNNotificationSettings>| {
            let status = unsafe { settings.as_ref() }.authorizationStatus();
            let mapped = if status == UNAuthorizationStatus::Authorized
                || status == UNAuthorizationStatus::Provisional
                || status == UNAuthorizationStatus::Ephemeral
            {
                NotificationPermissionState::Granted
            } else if status == UNAuthorizationStatus::Denied {
                NotificationPermissionState::Denied
            } else {
                NotificationPermissionState::NotDetermined
            };
            let _ = tx.send(mapped);
        });
        center.getNotificationSettingsWithCompletionHandler(&block);
        rx.recv_timeout(Duration::from_secs(2))
            .unwrap_or(NotificationPermissionState::NotDetermined)
    }

    fn request_permission(&self) -> NotificationPermissionState {
        if !self.bundled {
            return NotificationPermissionState::Unsupported;
        }
        let center = UNUserNotificationCenter::currentNotificationCenter();
        let (tx, rx) = mpsc::channel::<bool>();
        let block = RcBlock::new(move |granted: Bool, _err: *mut NSError| {
            let _ = tx.send(granted.as_bool());
        });
        let opts = UNAuthorizationOptions::Alert
            | UNAuthorizationOptions::Sound
            | UNAuthorizationOptions::Badge;
        center.requestAuthorizationWithOptions_completionHandler(opts, &block);
        let _ = rx.recv_timeout(Duration::from_secs(30));
        self.permission_state()
    }

    fn open_os_settings(&self) -> Result<(), String> {
        Command::new("open")
            .arg("x-apple.systempreferences:com.apple.Notifications-Settings.extension")
            .spawn()
            .map(|_| ())
            .map_err(|e| format!("failed to open macOS Notification Settings: {e}"))
    }

    fn deliver(&self, payload: &OsNotificationPayload) -> Result<(), String> {
        if !self.bundled {
            return Err(
                "macOS OS notifications require a bundled .app (unavailable in bare dev binary)"
                    .into(),
            );
        }
        let center = UNUserNotificationCenter::currentNotificationCenter();
        let content = UNMutableNotificationContent::new();
        content.setTitle(&NSString::from_str(&payload.title));
        content.setBody(&NSString::from_str(&payload.body));
        content.setSound(Some(&UNNotificationSound::defaultSound()));

        let category_id = if payload.approval_id.is_some() {
            CAT_APPROVAL
        } else if !payload.actions.is_empty() {
            CAT_THREAD
        } else {
            CAT_INFO
        };
        content.setCategoryIdentifier(&NSString::from_str(category_id));

        // Attach navigation + action IDs to userInfo for click/action callbacks.
        let mut keys: Vec<Retained<NSString>> = Vec::new();
        let mut vals: Vec<Retained<NSString>> = Vec::new();
        if let Ok(nav_json) = serde_json::to_string(&payload.navigation) {
            keys.push(NSString::from_str(USERINFO_NAV_JSON));
            vals.push(NSString::from_str(&nav_json));
        }
        if let Some(ref aid) = payload.approval_id {
            keys.push(NSString::from_str(USERINFO_APPROVAL_ID));
            vals.push(NSString::from_str(aid));
        }
        if let Some(ref gid) = payload.goal_id {
            keys.push(NSString::from_str(USERINFO_GOAL_ID));
            vals.push(NSString::from_str(gid));
        }
        if !keys.is_empty() {
            let key_refs: Vec<&NSString> = keys.iter().map(|k| &**k).collect();
            let val_refs: Vec<&NSString> = vals.iter().map(|v| &**v).collect();
            let dict = NSDictionary::from_slices(&key_refs, &val_refs);
            let untyped: &NSDictionary<objc2::runtime::AnyObject, objc2::runtime::AnyObject> = unsafe {
                &*(Retained::as_ptr(&dict)
                    as *const NSDictionary<objc2::runtime::AnyObject, objc2::runtime::AnyObject>)
            };
            unsafe {
                content.setUserInfo(untyped);
            }
        }

        let _ = payload.category; // category routed via category_id above
        let req = UNNotificationRequest::requestWithIdentifier_content_trigger(
            &NSString::from_str(&payload.key),
            &content,
            None,
        );
        center.addNotificationRequest_withCompletionHandler(&req, None);
        Ok(())
    }

    fn withdraw(&self, key: &str) {
        if !self.bundled {
            return;
        }
        let center = UNUserNotificationCenter::currentNotificationCenter();
        let ids = NSArray::from_retained_slice(&[NSString::from_str(key)]);
        center.removeDeliveredNotificationsWithIdentifiers(&ids);
        center.removePendingNotificationRequestsWithIdentifiers(&ids);
    }
}
