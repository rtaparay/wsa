// SPDX-License-Identifier: Apache-2.0
// WSA-Next © 2026 Marek Wesołowski - wesmar
//! What needs a library of the Android platform that the NDK does not have (feature `platform`,
//! which Soong always sets): binder's service manager (`libbinder_rs`) and SQLite (`librusqlite`).
//! Without the feature both do nothing, so that the rest can be built and tested elsewhere. Only the
//! launcher links them, and only it needs them.

#[cfg(feature = "platform")]
pub use with_platform::{google_answer, wait_for_system_app};

/// Waits until Microsoft's SystemApp is initialized: `IWsaSystemApp`'s second transaction,
/// `waitForInitialized`, returns once the app is, which is when it starts sending WsaClient its
/// heartbeat.
#[cfg(not(feature = "platform"))]
pub fn wait_for_system_app() {}

/// Google's answer for this device's ID in Play services' settings (gservices): about a day for a
/// new ID nobody registered, about 75 days after a registration (measured 2026-12-09). `None` when
/// the database could not be read.
#[cfg(not(feature = "platform"))]
#[must_use]
pub fn google_answer() -> Option<wsa_elevate::text::GoogleAnswer> {
    None
}

#[cfg(feature = "platform")]
mod with_platform {
    use binder::binder_impl::{Binder, BorrowedParcel, IBinderInternal, TransactionCode};
    use binder::{Interface, ProcessState, StatusCode, Strong};
    use rusqlite::types::ValueRef;
    use rusqlite::{Connection, OpenFlags};

    use wsa_elevate::text::GoogleAnswer;

    const SYSTEM_APP: &str = "com.microsoft.windows.systemapp.IWsaSystemApp";
    const WAIT_FOR_INITIALIZED: TransactionCode = 2;
    const GSERVICES: &str = "/data/data/com.google.android.gms/databases/gservices.db";

    /// The interface by its name only, which a transaction starts with.
    trait IWsaSystemApp: Interface {}

    binder::declare_binder_interface! {
        IWsaSystemApp[SYSTEM_APP] {
            native: BnWsaSystemApp(not_served),
            proxy: BpWsaSystemApp,
        }
    }

    impl IWsaSystemApp for BpWsaSystemApp {}
    impl IWsaSystemApp for Binder<BnWsaSystemApp> {}

    fn not_served(
        _: &dyn IWsaSystemApp,
        _: TransactionCode,
        _: &BorrowedParcel<'_>,
        _: &mut BorrowedParcel<'_>,
    ) -> Result<(), StatusCode> {
        Err(StatusCode::UNKNOWN_TRANSACTION)
    }

    /// Waits until Microsoft's SystemApp is initialized: `IWsaSystemApp`'s second transaction,
    /// `waitForInitialized`, returns once the app is, which is when it starts sending WsaClient its
    /// heartbeat.
    pub fn wait_for_system_app() {
        // Waiting for a service hears of it through a callback, so it needs binder threads.
        ProcessState::start_thread_pool();
        let Some(service) = binder::wait_for_service(SYSTEM_APP) else {
            return;
        };
        let app: Result<Strong<dyn IWsaSystemApp>, StatusCode> = service.into_interface();
        if let Ok(app) = app {
            let _ = app.as_binder().transact(WAIT_FOR_INITIALIZED, 0, |_| Ok(()));
        }
    }

    /// Google's answer for this device's ID in Play services' settings (gservices): about a day for
    /// a new ID nobody registered, about 75 days after a registration (measured 2026-12-09). `None`
    /// when the database could not be read. Both entries come from one read of it, read only,
    /// after Play services were stopped.
    #[must_use]
    pub fn google_answer() -> Option<GoogleAnswer> {
        read(GSERVICES).ok()
    }

    fn read(path: &str) -> rusqlite::Result<GoogleAnswer> {
        let database = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        let mut query = database.prepare(
            "SELECT name, value FROM main WHERE name IN \
             ('uncertified_status', 'uncertified_status_expiration_time_ms')",
        )?;
        let mut rows = query.query([])?;
        let mut answer = GoogleAnswer::default();
        while let Some(row) = rows.next()? {
            let ValueRef::Text(name) = row.get_ref(0)? else {
                continue;
            };
            match row.get_ref(1)? {
                ValueRef::Text(value) => answer.set(name, value),
                ValueRef::Integer(value) => answer.set(name, value.to_string().as_bytes()),
                _ => {}
            }
        }
        Ok(answer)
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn reads_the_database() {
            let path = format!("/tmp/wsa-gservices-{}.db", std::process::id());
            let _ = std::fs::remove_file(&path);
            assert!(read(&path).is_err());
            let database = Connection::open(&path).unwrap();
            database
                .execute_batch(
                    "CREATE TABLE main (name TEXT, value); INSERT INTO main VALUES ('uncertified_status', '1'), \
                     ('uncertified_status_expiration_time_ms', 1770000000000), ('other', 'x');",
                )
                .unwrap();
            let answer = read(&path).unwrap();
            assert_eq!((answer.status.as_str(), answer.until.as_str()), ("1", "1770000000000"));
            std::fs::remove_file(&path).unwrap();
        }
    }
}
