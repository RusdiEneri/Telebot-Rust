pub trait AccessPolicy: Send + Sync {
    fn is_allowed(&self, user_id: u64) -> bool;
    fn is_admin(&self, user_id: u64) -> bool;
}

