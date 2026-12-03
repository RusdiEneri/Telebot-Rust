use std::collections::HashSet;

use crate::domain::security::AccessPolicy;

#[derive(Debug, Clone)]
pub struct AllowlistAccessPolicy {
    allowed_user_ids: Option<HashSet<u64>>,
    admin_user_ids: HashSet<u64>,
}

impl AllowlistAccessPolicy {
    pub fn new(allowed_user_ids: Option<HashSet<u64>>, admin_user_ids: HashSet<u64>) -> Self {
        Self {
            allowed_user_ids,
            admin_user_ids,
        }
    }
}

impl AccessPolicy for AllowlistAccessPolicy {
    fn is_allowed(&self, user_id: u64) -> bool {
        match &self.allowed_user_ids {
            None => true,
            Some(allowlist) => allowlist.contains(&user_id) || self.admin_user_ids.contains(&user_id),
        }
    }

    fn is_admin(&self, user_id: u64) -> bool {
        self.admin_user_ids.contains(&user_id)
    }
}

