//! Autorizaciones temporales por operación, solo en memoria.

use std::time::SystemTime;

/// Autorizaciones temporales de una sesión. Nunca se escriben en disco y el
/// tiempo se pasa explícitamente a cada método para poder probarlas sin esperas.
#[derive(Clone, Debug, Default)]
pub struct JitGrants {
    scoped: Vec<ScopedGrant>,
    next_id: u64,
}

/// Una autorización temporal para una acción y un ámbito exactos.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ScopedGrant {
    /// Identificador estable dentro de la sesión, para revocarla individualmente.
    pub id: u64,
    pub server_id: String,
    pub action: String,
    pub scope: String,
    pub expires_at: SystemTime,
}

impl JitGrants {
    pub fn new() -> Self {
        Self::default()
    }

    /// Concede una acción concreta sobre un ámbito (por ejemplo una ruta) hasta
    /// `expires_at` y devuelve el identificador de la concesión.
    pub fn grant_scoped_allow(
        &mut self,
        server_id: impl Into<String>,
        action: impl Into<String>,
        scope: impl Into<String>,
        expires_at: SystemTime,
    ) -> u64 {
        self.next_id += 1;
        let id = self.next_id;
        self.scoped.push(ScopedGrant {
            id,
            server_id: server_id.into(),
            action: action.into(),
            scope: scope.into(),
            expires_at,
        });
        id
    }

    /// Elimina todas las concesiones de un servidor.
    pub fn revoke_server(&mut self, server_id: &str) {
        self.scoped.retain(|grant| grant.server_id != server_id);
    }

    /// Elimina una concesión. Devuelve `false` si ya no existía.
    pub fn revoke(&mut self, id: u64) -> bool {
        let before = self.scoped.len();
        self.scoped.retain(|grant| grant.id != id);
        self.scoped.len() != before
    }

    /// Elimina todas las concesiones, incluidas las de todos los servidores.
    pub fn revoke_all(&mut self) {
        self.scoped.clear();
    }

    /// Descarta las concesiones cuyo vencimiento ya se alcanzó.
    pub fn prune_expired(&mut self, now: SystemTime) {
        self.scoped.retain(|grant| grant.expires_at > now);
    }

    /// Concesiones vivas en el instante indicado, de la que vence antes a la
    /// que vence después.
    pub fn active(&self, now: SystemTime) -> Vec<&ScopedGrant> {
        let mut grants: Vec<_> = self
            .scoped
            .iter()
            .filter(|grant| grant.expires_at > now)
            .collect();
        grants.sort_by_key(|grant| (grant.expires_at, grant.id));
        grants
    }

    /// Comprueba una concesión efímera para una acción y un ámbito exactos.
    pub fn has_scoped_allow(
        &self,
        server_id: &str,
        action: &str,
        scope: &str,
        now: SystemTime,
    ) -> bool {
        self.scoped.iter().any(|grant| {
            grant.server_id == server_id
                && grant.action == action
                && grant.scope == scope
                && grant.expires_at > now
        })
    }

    /// Comprueba las concesiones vivas aplicando un predicado al ámbito guardado.
    /// Permite al motor normalizar rutas antes de compararlas con el ámbito.
    pub fn any_scoped_allow(
        &self,
        server_id: &str,
        action: &str,
        now: SystemTime,
        mut matches_scope: impl FnMut(&str) -> bool,
    ) -> bool {
        self.scoped.iter().any(|grant| {
            grant.server_id == server_id
                && grant.action == action
                && grant.expires_at > now
                && matches_scope(&grant.scope)
        })
    }

    /// Número de concesiones vivas en el instante indicado, para introspección.
    pub fn active_count(&self, now: SystemTime) -> usize {
        self.scoped
            .iter()
            .filter(|grant| grant.expires_at > now)
            .count()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, UNIX_EPOCH};

    fn at(secs: u64) -> SystemTime {
        UNIX_EPOCH + Duration::from_secs(secs)
    }

    #[test]
    fn revoke_server_removes_only_that_servers_grants() {
        let mut grants = JitGrants::new();
        grants.grant_scoped_allow("prod", "fs_read", "/srv/api", at(500));
        grants.grant_scoped_allow("dev", "fs_read", "/srv/api", at(500));
        grants.revoke_server("prod");
        assert!(!grants.has_scoped_allow("prod", "fs_read", "/srv/api", at(100)));
        assert!(grants.has_scoped_allow("dev", "fs_read", "/srv/api", at(100)));
    }

    #[test]
    fn revoke_all_clears_everything() {
        let mut grants = JitGrants::new();
        grants.grant_scoped_allow("a", "exec", "ls", at(500));
        grants.grant_scoped_allow("b", "exec", "ls", at(500));
        grants.revoke_all();
        assert_eq!(grants.active_count(at(100)), 0);
    }

    #[test]
    fn scoped_allow_matches_action_and_scope_with_ttl() {
        let mut grants = JitGrants::new();
        grants.grant_scoped_allow("prod", "fs_read", "/tmp/app.log", at(900));
        assert!(grants.has_scoped_allow("prod", "fs_read", "/tmp/app.log", at(100)));
        assert!(!grants.has_scoped_allow("prod", "fs_write", "/tmp/app.log", at(100)));
        assert!(!grants.has_scoped_allow("prod", "fs_read", "/tmp/other", at(100)));
        assert!(!grants.has_scoped_allow("dev", "fs_read", "/tmp/app.log", at(100)));
        assert!(!grants.has_scoped_allow("prod", "fs_read", "/tmp/app.log", at(900)));
    }

    #[test]
    fn any_scoped_allow_applies_a_predicate_to_the_granted_scope() {
        let mut grants = JitGrants::new();
        grants.grant_scoped_allow("prod", "fs_read", "/srv//api/./app.js", at(500));
        assert!(
            grants.any_scoped_allow("prod", "fs_read", at(100), |scope| scope
                .split('/')
                .filter(|part| !part.is_empty() && *part != ".")
                .collect::<Vec<_>>()
                .join("/")
                == "srv/api/app.js")
        );
        assert!(!grants.any_scoped_allow("prod", "fs_read", at(500), |_| true));
    }

    #[test]
    fn prune_expired_removes_only_expired_grants() {
        let mut grants = JitGrants::new();
        grants.grant_scoped_allow("a", "exec", "ls", at(50));
        grants.grant_scoped_allow("b", "exec", "ls", at(300));
        grants.prune_expired(at(200));
        assert_eq!(grants.active_count(at(200)), 1);
        assert!(grants.has_scoped_allow("b", "exec", "ls", at(200)));
    }

    #[test]
    fn active_lists_live_grants_by_expiry_and_skips_expired_ones() {
        let mut grants = JitGrants::new();
        let late = grants.grant_scoped_allow("a", "fs_write", "/late", at(900));
        let expired = grants.grant_scoped_allow("a", "fs_write", "/old", at(50));
        let soon = grants.grant_scoped_allow("b", "exec_command", "ls", at(300));
        let listed = grants.active(at(100));
        assert_eq!(
            listed.iter().map(|grant| grant.id).collect::<Vec<_>>(),
            [soon, late]
        );
        assert!(listed.iter().all(|grant| grant.id != expired));
        assert_eq!(listed[0].server_id, "b");
        assert_eq!(listed[0].action, "exec_command");
        assert_eq!(listed[0].scope, "ls");
        assert_eq!(listed[0].expires_at, at(300));
    }

    #[test]
    fn revoke_removes_one_grant_by_id() {
        let mut grants = JitGrants::new();
        let first = grants.grant_scoped_allow("a", "fs_write", "/one", at(500));
        let second = grants.grant_scoped_allow("a", "fs_write", "/two", at(500));
        assert_ne!(first, second);
        assert!(grants.revoke(first));
        assert!(!grants.revoke(first));
        assert!(!grants.has_scoped_allow("a", "fs_write", "/one", at(100)));
        assert!(grants.has_scoped_allow("a", "fs_write", "/two", at(100)));
        let third = grants.grant_scoped_allow("a", "fs_write", "/one", at(500));
        assert_ne!(third, first, "ids are not reused");
    }
}
