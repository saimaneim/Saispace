//! A small Spanish <-> English glossary of everyday engineering words.
//!
//! Memories are often written in one language and searched in the other
//! ("caducidad sesion" for a note about session TTLs). Each query word is
//! widened with its translations, so lexical search and duplicate detection
//! still meet across the two languages. Lookups are case- and
//! accent-insensitive.

use std::collections::HashMap;
use std::sync::OnceLock;

/// Spanish word (accents dropped) and the English words it stands for.
const PAIRS: &[(&str, &[&str])] = &[
    ("actualizar", &["update", "upgrade"]),
    ("actualizacion", &["update", "upgrade"]),
    ("ajustes", &["settings"]),
    ("alerta", &["alert"]),
    ("alertas", &["alerts", "alert"]),
    ("apagado", &["shutdown"]),
    ("archivo", &["file"]),
    ("archivos", &["files", "file"]),
    ("arranque", &["startup", "boot"]),
    ("autenticacion", &["authentication", "auth"]),
    ("autorizacion", &["authorization"]),
    ("aviso", &["warning"]),
    ("bloqueo", &["lock", "deadlock"]),
    ("bloqueos", &["locks", "deadlock"]),
    ("borrar", &["delete", "remove"]),
    ("boton", &["button"]),
    ("caducidad", &["expiry", "expiration", "ttl"]),
    ("caduca", &["expires", "expiry", "ttl"]),
    ("caducado", &["expired"]),
    ("caido", &["down", "outage"]),
    ("carpeta", &["folder", "directory"]),
    ("centavos", &["cents", "cent"]),
    ("centimos", &["cents", "cent"]),
    ("certificado", &["certificate"]),
    ("cifrado", &["encryption", "encrypted"]),
    ("clave", &["key", "secret"]),
    ("claves", &["keys", "key", "secret"]),
    ("cliente", &["client", "customer"]),
    ("clientes", &["clients", "customers"]),
    ("cobro", &["charge", "payment"]),
    ("cobros", &["charges", "payments"]),
    ("cola", &["queue"]),
    ("compilacion", &["build", "compile"]),
    ("compilar", &["build", "compile"]),
    ("conexion", &["connection"]),
    ("conexiones", &["connections", "connection"]),
    ("configuracion", &["config", "configuration", "settings"]),
    ("consulta", &["query"]),
    ("consultas", &["queries", "query"]),
    ("contenedor", &["container"]),
    ("contrasena", &["password"]),
    ("copia", &["backup", "copy"]),
    ("correo", &["email", "mail"]),
    ("cuenta", &["account"]),
    ("cuentas", &["accounts", "account"]),
    ("datos", &["data"]),
    ("dependencia", &["dependency"]),
    ("dependencias", &["dependencies", "dependency"]),
    ("desarrollo", &["development", "dev"]),
    ("descargar", &["download"]),
    ("desplegar", &["deploy"]),
    ("despliegue", &["deploy", "deployment"]),
    ("duplicado", &["duplicate"]),
    ("duplicados", &["duplicates", "duplicate"]),
    ("eliminar", &["delete", "remove"]),
    ("enlace", &["link"]),
    ("entorno", &["environment", "env"]),
    ("envio", &["shipping", "send"]),
    ("esquema", &["schema"]),
    ("espera", &["wait", "timeout"]),
    ("exportar", &["export"]),
    ("factura", &["invoice"]),
    ("facturas", &["invoices", "invoice"]),
    ("fallo", &["failure", "bug", "error"]),
    ("fallos", &["failures", "bugs", "errors"]),
    ("fecha", &["date"]),
    ("fichero", &["file"]),
    ("ficheros", &["files", "file"]),
    ("firma", &["signature"]),
    ("formulario", &["form"]),
    ("fusionar", &["merge"]),
    ("hilo", &["thread"]),
    ("horaria", &["timezone"]),
    ("idioma", &["language", "locale"]),
    ("importar", &["import"]),
    ("impuesto", &["tax"]),
    ("impuestos", &["taxes", "tax"]),
    ("indice", &["index"]),
    ("informe", &["report"]),
    ("interbloqueo", &["deadlock"]),
    ("interbloqueos", &["deadlocks", "deadlock"]),
    ("iva", &["vat"]),
    ("lento", &["slow", "latency"]),
    ("lentitud", &["slowness", "latency"]),
    ("limite", &["limit"]),
    ("memoria", &["memory"]),
    ("migracion", &["migration"]),
    ("migraciones", &["migrations", "migration"]),
    ("moneda", &["currency"]),
    ("notificacion", &["notification"]),
    ("nube", &["cloud"]),
    ("pagina", &["page"]),
    ("pago", &["payment"]),
    ("pagos", &["payments", "payment"]),
    ("pantalla", &["screen"]),
    ("pedido", &["order"]),
    ("pedidos", &["orders", "order"]),
    ("permiso", &["permission"]),
    ("permisos", &["permissions", "permission"]),
    ("plantilla", &["template"]),
    ("produccion", &["production", "prod"]),
    ("proveedor", &["provider", "vendor"]),
    ("prueba", &["test"]),
    ("pruebas", &["tests", "test"]),
    ("rama", &["branch"]),
    ("redondeo", &["rounding"]),
    ("registro", &["log", "logging"]),
    ("registros", &["logs", "log"]),
    ("reiniciar", &["restart", "reboot"]),
    ("reinicio", &["restart", "reboot"]),
    ("reintento", &["retry"]),
    ("reintentos", &["retries", "retry"]),
    ("rendimiento", &["performance"]),
    ("respaldo", &["backup"]),
    ("ruta", &["path", "route"]),
    ("rutas", &["paths", "routes"]),
    ("saldo", &["balance"]),
    ("saldos", &["balances", "balance"]),
    ("seguridad", &["security"]),
    ("servidor", &["server"]),
    ("sesion", &["session"]),
    ("sesiones", &["sessions", "session"]),
    ("subir", &["upload", "push"]),
    ("tabla", &["table"]),
    ("tablas", &["tables", "table"]),
    ("tarea", &["task", "job"]),
    ("tareas", &["tasks", "jobs"]),
    ("tasa", &["rate"]),
    ("usuario", &["user"]),
    ("usuarios", &["users", "user"]),
];

/// `word` lowercased with Spanish accents dropped, the way FTS5 folds it.
#[must_use]
pub fn fold(word: &str) -> String {
    word.chars()
        .flat_map(char::to_lowercase)
        .map(|c| match c {
            'á' | 'à' | 'ä' | 'â' | 'ã' | 'å' => 'a',
            'é' | 'è' | 'ë' | 'ê' => 'e',
            'í' | 'ì' | 'ï' | 'î' => 'i',
            'ó' | 'ò' | 'ö' | 'ô' | 'õ' => 'o',
            'ú' | 'ù' | 'ü' | 'û' => 'u',
            'ñ' => 'n',
            'ç' => 'c',
            other => other,
        })
        .collect()
}

fn table() -> &'static HashMap<&'static str, Vec<&'static str>> {
    static TABLE: OnceLock<HashMap<&'static str, Vec<&'static str>>> = OnceLock::new();
    TABLE.get_or_init(|| {
        let mut table: HashMap<&'static str, Vec<&'static str>> = HashMap::new();
        for (spanish, english) in PAIRS {
            for word in *english {
                push_unique(table.entry(spanish).or_default(), word);
                push_unique(table.entry(word).or_default(), spanish);
            }
        }
        table
    })
}

fn push_unique(list: &mut Vec<&'static str>, word: &'static str) {
    if !list.contains(&word) {
        list.push(word);
    }
}

/// The translations of `word` in the other language, if the glossary knows it.
#[must_use]
pub fn translations(word: &str) -> &'static [&'static str] {
    table().get(fold(word).as_str()).map_or(&[], Vec::as_slice)
}

/// One language-neutral form of `word`: the first English word for a Spanish
/// entry, the word itself otherwise. Two texts that say the same thing in
/// different languages then share these canonical words.
#[must_use]
pub fn canonical(word: &str) -> String {
    static ENGLISH: OnceLock<HashMap<&'static str, &'static str>> = OnceLock::new();
    let english = ENGLISH.get_or_init(|| {
        PAIRS
            .iter()
            .filter_map(|(spanish, english)| Some((*spanish, *english.first()?)))
            .collect()
    });
    let folded = fold(word);
    english
        .get(folded.as_str())
        .map_or(folded, |english| (*english).to_string())
}

#[cfg(test)]
mod tests {
    use super::{canonical, translations};

    #[test]
    fn translates_both_ways_ignoring_case_and_accents() {
        assert!(translations("Sesión").contains(&"session"));
        assert!(translations("session").contains(&"sesion"));
        assert!(translations("deadlock").contains(&"interbloqueo"));
        assert_eq!(translations("kubernetes").len(), 0);
    }

    #[test]
    fn canonical_maps_spanish_to_english() {
        assert_eq!(canonical("Caducidad"), "expiry");
        assert_eq!(canonical("expiry"), "expiry");
        assert_eq!(canonical("Redis"), "redis");
    }
}
