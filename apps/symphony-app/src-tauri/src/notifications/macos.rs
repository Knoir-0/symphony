//! macOS native `UNUserNotificationCenter` notification dispatcher:
//! - Registers `SYMPHONY_APPROVAL` category with `Approve Once`, `Allow for Session`, and `Deny`
//!   background actions (no forced app activation when clicking an action button).
//! - Handles tap-to-open deep linking and inline actions via `UNUserNotificationCenterDelegate`.
//! - Supports programmatic dismissal (`removeDeliveredNotificationsWithIdentifiers:`) for
//!   cross-device read/resolution sync.
//! - Detects unbundled `tauri dev` runs cleanly (`NSBundle.mainBundle().bundleIdentifier()`) and
//!   degrades gracefully without crashing `UNUserNotificationCenter`.

use std::sync::OnceLock;

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::{Bool, NSObjectProtocol};
use objc2::{define_class, msg_send, AnyThread};
use objc2_foundation::{NSArray, NSBundle, NSDictionary, NSError, NSObject, NSSet, NSString};
use objc2_user_notifications::{
    UNAuthorizationOptions, UNAuthorizationStatus, UNMutableNotificationContent, UNNotification,
    UNNotificationAction, UNNotificationActionOptions, UNNotificationCategory,
    UNNotificationCategoryOptions, UNNotificationPresentationOptions, UNNotificationRequest,
    UNNotificationResponse, UNNotificationSettings, UNNotificationSound, UNUserNotificationCenter,
    UNUserNotificationCenterDelegate,
};

use super::{
    handle_os_notification_callback, OsNotificationCallback, OsNotificationDispatch,
    OsNotificationPermissionDto, OsNotificationPermissionStatus, ACTION_APPROVE_ONCE,
    ACTION_APPROVE_SESSION, ACTION_DEFAULT, ACTION_DENY,
};

const CATEGORY_APPROVAL: &str = "SYMPHONY_APPROVAL";
const CATEGORY_DEFAULT: &str = "SYMPHONY_DEFAULT";
const KEY_NOTIFICATION_ID: &str = "symphony_notification_id";
const KEY_DEEP_LINK_JSON: &str = "symphony_deep_link_json";
const KEY_APPROVAL_ID: &str = "symphony_approval_id";
const DEFAULT_ACTION_IDENTIFIER: &str = "com.apple.UNNotificationDefaultActionIdentifier";

/// Returns true only when running inside a proper `.app` bundle with an `Info.plist`
/// bundle identifier. Calling `UNUserNotificationCenter::currentNotificationCenter()` from an
/// unbundled binary (such as `cargo run` / `tauri dev`) raises an Objective-C `NSInternalInconsistencyException`.
fn has_app_bundle() -> bool {
    let bundle = NSBundle::mainBundle();
    let has_id = bundle.bundleIdentifier().is_some();
    let path = bundle.bundlePath().to_string();
    has_id && path.ends_with(".app")
}

define_class!(
    #[unsafe(super(NSObject))]
    #[name = "SymphonyUNNotificationDelegate"]
    #[ivars = ()]
    struct SymphonyNotificationDelegate;

    unsafe impl NSObjectProtocol for SymphonyNotificationDelegate {}

    unsafe impl UNUserNotificationCenterDelegate for SymphonyNotificationDelegate {
        #[unsafe(method(userNotificationCenter:willPresentNotification:withCompletionHandler:))]
        fn will_present(
            &self,
            _center: &UNUserNotificationCenter,
            _notification: &UNNotification,
            completion_handler: &block2::DynBlock<dyn Fn(UNNotificationPresentationOptions)>,
        ) {
            // Focus suppression is already enforced in Rust; allow explicitly dispatched banners
            // (including "Send Test Notification") to render cleanly.
            let opts = UNNotificationPresentationOptions::Banner
                | UNNotificationPresentationOptions::Sound
                | UNNotificationPresentationOptions::List;
            completion_handler.call((opts,));
        }

        #[unsafe(method(userNotificationCenter:didReceiveNotificationResponse:withCompletionHandler:))]
        fn did_receive_response(
            &self,
            _center: &UNUserNotificationCenter,
            response: &UNNotificationResponse,
            completion_handler: &block2::DynBlock<dyn Fn()>,
        ) {
            let raw_action = response.actionIdentifier().to_string();
            let action_id = if raw_action == DEFAULT_ACTION_IDENTIFIER {
                ACTION_DEFAULT.to_string()
            } else {
                raw_action
            };

            let req = response.notification().request();
            let os_tag = req.identifier().to_string();
            let user_info = req.content().userInfo();

            let notification_id = dict_string(&user_info, KEY_NOTIFICATION_ID);
            let deep_link_json = dict_string(&user_info, KEY_DEEP_LINK_JSON);
            let approval_id = dict_string(&user_info, KEY_APPROVAL_ID);

            handle_os_notification_callback(OsNotificationCallback {
                action_id,
                os_tag,
                notification_id,
                deep_link_json,
                approval_id,
            });

            completion_handler.call(());
        }
    }
);

impl SymphonyNotificationDelegate {
    fn new() -> Retained<Self> {
        let this = Self::alloc().set_ivars(());
        unsafe { msg_send![super(this), init] }
    }
}

fn dict_string(dict: &NSDictionary, key: &str) -> Option<String> {
    let ns_key = NSString::from_str(key);
    let obj = dict.objectForKey(&ns_key)?;
    let ns_str: Option<Retained<NSString>> = obj.downcast().ok();
    ns_str.map(|s| s.to_string())
}

struct DelegateHolder(Retained<SymphonyNotificationDelegate>);
// SAFETY: `SymphonyNotificationDelegate` is an immutable NSObject delegate retained for app lifetime.
unsafe impl Send for DelegateHolder {}
unsafe impl Sync for DelegateHolder {}

static DELEGATE: OnceLock<DelegateHolder> = OnceLock::new();

pub fn init_macos_notifications() {
    if !has_app_bundle() {
        return;
    }
    let center = UNUserNotificationCenter::currentNotificationCenter();

    // Register delegate once and retain for process lifetime.
    let holder = DELEGATE.get_or_init(|| DelegateHolder(SymphonyNotificationDelegate::new()));
    let proto: &objc2::runtime::ProtocolObject<dyn UNUserNotificationCenterDelegate> =
        objc2::runtime::ProtocolObject::from_ref(&*holder.0);
    center.setDelegate(Some(proto));

    // Register approval category with 3 inline actions.
    let approve_once = UNNotificationAction::actionWithIdentifier_title_options(
        &NSString::from_str(ACTION_APPROVE_ONCE),
        &NSString::from_str("Approve Once"),
        UNNotificationActionOptions::empty(),
    );
    let approve_session = UNNotificationAction::actionWithIdentifier_title_options(
        &NSString::from_str(ACTION_APPROVE_SESSION),
        &NSString::from_str("Allow for Session"),
        UNNotificationActionOptions::empty(),
    );
    let deny = UNNotificationAction::actionWithIdentifier_title_options(
        &NSString::from_str(ACTION_DENY),
        &NSString::from_str("Deny"),
        UNNotificationActionOptions::Destructive,
    );

    let actions = NSArray::from_retained_slice(&[approve_once, approve_session, deny]);
    let empty_intents: Retained<NSArray<NSString>> = NSArray::new();

    let approval_cat =
        UNNotificationCategory::categoryWithIdentifier_actions_intentIdentifiers_options(
            &NSString::from_str(CATEGORY_APPROVAL),
            &actions,
            &empty_intents,
            UNNotificationCategoryOptions::empty(),
        );
    let empty_actions: Retained<NSArray<UNNotificationAction>> = NSArray::new();
    let default_cat =
        UNNotificationCategory::categoryWithIdentifier_actions_intentIdentifiers_options(
            &NSString::from_str(CATEGORY_DEFAULT),
            &empty_actions,
            &empty_intents,
            UNNotificationCategoryOptions::empty(),
        );

    let cat_set = NSSet::from_retained_slice(&[approval_cat, default_cat]);
    center.setNotificationCategories(&cat_set);
}

pub async fn get_permission_status() -> OsNotificationPermissionDto {
    if !has_app_bundle() {
        return OsNotificationPermissionDto {
            status: OsNotificationPermissionStatus::UnsupportedUnbundled,
            can_request: false,
            can_open_settings: true,
            note: Some(
                "Running unbundled (tauri dev). macOS OS banners & inline actions require a bundled Symphony.app; in-app Inbox and toasts remain active."
                    .into(),
            ),
        };
    }

    let rx = {
        let (tx, rx) = tokio::sync::oneshot::channel::<UNAuthorizationStatus>();
        let tx_cell = std::sync::Mutex::new(Some(tx));
        let block = RcBlock::new(move |settings: std::ptr::NonNull<UNNotificationSettings>| {
            // SAFETY: `UNUserNotificationCenter` passes a valid `UNNotificationSettings` reference.
            let status = unsafe { settings.as_ref() }.authorizationStatus();
            if let Ok(mut guard) = tx_cell.lock() {
                if let Some(sender) = guard.take() {
                    let _ = sender.send(status);
                }
            }
        });

        let center = UNUserNotificationCenter::currentNotificationCenter();
        center.getNotificationSettingsWithCompletionHandler(&block);
        rx
    };

    let auth = tokio::time::timeout(std::time::Duration::from_secs(3), rx)
        .await
        .ok()
        .and_then(|r| r.ok())
        .unwrap_or(UNAuthorizationStatus::NotDetermined);

    match auth {
        UNAuthorizationStatus::Authorized
        | UNAuthorizationStatus::Provisional
        | UNAuthorizationStatus::Ephemeral => OsNotificationPermissionDto {
            status: OsNotificationPermissionStatus::Granted,
            can_request: false,
            can_open_settings: true,
            note: None,
        },
        UNAuthorizationStatus::Denied => OsNotificationPermissionDto {
            status: OsNotificationPermissionStatus::Denied,
            can_request: false,
            can_open_settings: true,
            note: Some("Notifications are disabled for Symphony in macOS System Settings.".into()),
        },
        _ => OsNotificationPermissionDto {
            status: OsNotificationPermissionStatus::NotDetermined,
            can_request: true,
            can_open_settings: true,
            note: Some(
                "Grant permission so Symphony can alert you while in the background.".into(),
            ),
        },
    }
}

pub async fn request_permission() -> OsNotificationPermissionDto {
    if !has_app_bundle() {
        return get_permission_status().await;
    }

    let rx = {
        let (tx, rx) = tokio::sync::oneshot::channel::<bool>();
        let tx_cell = std::sync::Mutex::new(Some(tx));
        let block = RcBlock::new(move |granted: Bool, _err: *mut NSError| {
            if let Ok(mut guard) = tx_cell.lock() {
                if let Some(sender) = guard.take() {
                    let _ = sender.send(granted.as_bool());
                }
            }
        });

        let center = UNUserNotificationCenter::currentNotificationCenter();
        let opts = UNAuthorizationOptions::Alert
            | UNAuthorizationOptions::Badge
            | UNAuthorizationOptions::Sound;
        center.requestAuthorizationWithOptions_completionHandler(opts, &block);
        rx
    };

    let _ = tokio::time::timeout(std::time::Duration::from_secs(15), rx).await;
    get_permission_status().await
}

pub fn open_system_settings() -> Result<(), String> {
    std::process::Command::new("open")
        .arg("x-apple.systempreferences:com.apple.Notifications-Settings.extension")
        .spawn()
        .map_err(|e| format!("failed to open macOS Notification Settings: {e}"))?;
    Ok(())
}

pub fn dispatch_notification(payload: OsNotificationDispatch) {
    if !has_app_bundle() {
        return;
    }
    init_macos_notifications();

    let content = UNMutableNotificationContent::new();
    content.setTitle(&NSString::from_str(&payload.title));
    if let Some(ref sub) = payload.subtitle {
        if !sub.trim().is_empty() {
            content.setSubtitle(&NSString::from_str(sub));
        }
    }
    content.setBody(&NSString::from_str(&payload.body));
    let sound = UNNotificationSound::defaultSound();
    content.setSound(Some(&sound));
    content.setCategoryIdentifier(&NSString::from_str(if payload.supports_approval_actions {
        CATEGORY_APPROVAL
    } else {
        CATEGORY_DEFAULT
    }));

    // Attach userInfo metadata for delegate tap/action routing.
    let k_id = NSString::from_str(KEY_NOTIFICATION_ID);
    let v_id = NSString::from_str(&payload.id);
    let k_dl = NSString::from_str(KEY_DEEP_LINK_JSON);
    let v_dl = NSString::from_str(&payload.deep_link_json);
    let k_ap = NSString::from_str(KEY_APPROVAL_ID);
    let v_ap = NSString::from_str(payload.approval_id.as_deref().unwrap_or(""));

    let keys: [&NSString; 3] = [&k_id, &k_dl, &k_ap];
    let vals: [&NSString; 3] = [&v_id, &v_dl, &v_ap];
    let typed_dict: Retained<NSDictionary<NSString, NSString>> =
        NSDictionary::from_slices(&keys, &vals);
    // SAFETY: `NSDictionary<NSString, NSString>` is layout-identical to untyped `NSDictionary`.
    let untyped_dict: &NSDictionary = unsafe { &*(Retained::as_ptr(&typed_dict).cast()) };
    unsafe {
        content.setUserInfo(untyped_dict);
    }

    let request = UNNotificationRequest::requestWithIdentifier_content_trigger(
        &NSString::from_str(&payload.os_tag),
        &content,
        None,
    );

    let center = UNUserNotificationCenter::currentNotificationCenter();
    center.addNotificationRequest_withCompletionHandler(&request, None);
}

pub fn dismiss_notifications(tags: &[String]) {
    if !has_app_bundle() || tags.is_empty() {
        return;
    }
    let ns_tags: Vec<Retained<NSString>> = tags.iter().map(|t| NSString::from_str(t)).collect();
    let arr = NSArray::from_retained_slice(&ns_tags);
    let center = UNUserNotificationCenter::currentNotificationCenter();
    center.removeDeliveredNotificationsWithIdentifiers(&arr);
    center.removePendingNotificationRequestsWithIdentifiers(&arr);
}
