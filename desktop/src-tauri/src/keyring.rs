use anyhow::Result;
use std::collections::HashMap;

pub trait TokenStore: Send {
    fn get(&self, instance_url: &str) -> Result<Option<String>>;
    fn set(&mut self, instance_url: &str, token: &str) -> Result<()>;
    fn delete(&mut self, instance_url: &str) -> Result<()>;
}

pub struct SecretServiceStore;

impl TokenStore for SecretServiceStore {
    fn get(&self, instance_url: &str) -> Result<Option<String>> {
        match keyring::Entry::new("roomchord", instance_url)?.get_password() {
            Ok(token) => Ok(Some(token)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(error) => Err(error.into()),
        }
    }
    fn set(&mut self, instance_url: &str, token: &str) -> Result<()> {
        Ok(keyring::Entry::new("roomchord", instance_url)?.set_password(token)?)
    }
    fn delete(&mut self, instance_url: &str) -> Result<()> {
        match keyring::Entry::new("roomchord", instance_url)?.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(error) => Err(error.into()),
        }
    }
}

#[derive(Default)]
pub struct EphemeralStore(HashMap<String, String>);

impl TokenStore for EphemeralStore {
    fn get(&self, instance_url: &str) -> Result<Option<String>> {
        Ok(self.0.get(instance_url).cloned())
    }
    fn set(&mut self, instance_url: &str, token: &str) -> Result<()> {
        self.0.insert(instance_url.into(), token.into());
        Ok(())
    }
    fn delete(&mut self, instance_url: &str) -> Result<()> {
        self.0.remove(instance_url);
        Ok(())
    }
}

pub fn store_token_with_fallback(
    mut store: Box<dyn TokenStore>,
    instance_url: &str,
    token: &str,
) -> (Box<dyn TokenStore>, bool) {
    if store.set(instance_url, token).is_ok() {
        return (store, false);
    }
    // A get probe can succeed even when the collection cannot be written.
    // Preserve the session the server already issued.
    let mut fallback = EphemeralStore::default();
    fallback.0.insert(instance_url.into(), token.into());
    (Box::new(fallback), true)
}

fn select_store(store: Box<dyn TokenStore>, account: &str) -> (Box<dyn TokenStore>, bool) {
    if store.get(account).is_ok() {
        (store, false)
    } else {
        (Box::new(EphemeralStore::default()), true)
    }
}

pub fn available_store(instance_url: Option<&str>) -> (Box<dyn TokenStore>, bool) {
    select_store(
        Box::new(SecretServiceStore),
        instance_url.unwrap_or("availability-probe"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    struct Unavailable;
    impl TokenStore for Unavailable {
        fn get(&self, _: &str) -> Result<Option<String>> {
            anyhow::bail!("unavailable")
        }
        fn set(&mut self, _: &str, _: &str) -> Result<()> {
            unreachable!()
        }
        fn delete(&mut self, _: &str) -> Result<()> {
            unreachable!()
        }
    }
    #[test]
    fn selection_and_ephemeral_storage() {
        assert!(!select_store(Box::new(EphemeralStore::default()), "probe").1);
        let (mut store, ephemeral) = select_store(Box::new(Unavailable), "probe");
        assert!(ephemeral);
        store.set("https://one.example", "token").unwrap();
        assert_eq!(
            store.get("https://one.example").unwrap().as_deref(),
            Some("token")
        );
        assert_eq!(store.get("https://two.example").unwrap(), None);
        store.delete("https://one.example").unwrap();
        assert_eq!(store.get("https://one.example").unwrap(), None);
    }
}
