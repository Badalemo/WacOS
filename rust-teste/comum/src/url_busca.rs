//! Decide se uma URL escrita pelo modelo pode ser buscada pelo Shell (miniaturas das fontes da Ilha). Só std, sem rede:
//! o texto de uma página que o modelo leu não pode fazer o Shell pedir endereços da rede local ou do próprio PC.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

/// O host de `url` quando ela pode ser buscada, em minúsculas; None caso contrário. Só https na porta padrão, sem
/// usuário, sem IP escrito, sem host de uma palavra só. O DNS do host ainda precisa passar em `ip_publica`: esta função
/// só olha o texto.
pub fn host_permitido(url: &str) -> Option<String> {
    let rest = url.get(..8).filter(|p| p.eq_ignore_ascii_case("https://")).map(|_| &url[8..])?;
    let fim = rest.find(|c: char| matches!(c, '/' | '?' | '#')).unwrap_or(rest.len());
    let auth = &rest[..fim];
    // o curl aceita "\" e espaços de formas que mudam o host de verdade; nada disso entra
    if auth.is_empty() || auth.chars().any(|c| c == '@' || c == '\\' || c == '[' || c.is_whitespace() || c.is_control()) {
        return None;
    }
    let host = match auth.rsplit_once(':') {
        Some((h, "443")) => h,
        Some(_) => return None,
        None => auth,
    };
    let host = host.to_ascii_lowercase();
    if host.len() > 253 || host.parse::<IpAddr>().is_ok() || host == "localhost" || host.ends_with(".localhost") {
        return None;
    }
    // ponytail: só ASCII (nomes com acento chegam como xn--); mais seguro que deixar o curl decidir
    if !host.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'.') {
        return None;
    }
    let rotulos: Vec<&str> = host.split('.').collect();
    // "intranet" ou "127.1" não valem; o último rótulo é letras (o curl lê "0x7f.1" e "2130706433" como IP)
    let tld = *rotulos.last()?;
    let tld_ok = tld.len() >= 2 && (tld.bytes().all(|b| b.is_ascii_lowercase()) || tld.starts_with("xn--"));
    if rotulos.len() < 2 || !tld_ok || rotulos.iter().any(|r| r.is_empty() || r.starts_with('-') || r.ends_with('-')) {
        return None;
    }
    Some(host)
}

/// Endereço da internet pública. Recusa loopback, rede privada, link-local (inclui 169.254.169.254, o serviço de
/// metadados da nuvem), CGNAT, multicast e os blocos de documentação.
pub fn ip_publica(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(a) => v4_publico(a),
        IpAddr::V6(a) => match a.to_ipv4_mapped() {
            Some(v4) => v4_publico(v4),
            None => v6_publico(a),
        },
    }
}

fn v4_publico(a: Ipv4Addr) -> bool {
    let o = a.octets();
    !(o[0] == 0
        || o[0] == 10
        || o[0] == 127
        || o[0] >= 224 // multicast e reservado (inclui 255.255.255.255)
        || (o[0] == 100 && o[1] & 0xC0 == 64) // 100.64.0.0/10 (CGNAT)
        || (o[0] == 169 && o[1] == 254)
        || (o[0] == 172 && o[1] & 0xF0 == 16)
        || (o[0] == 192 && o[1] == 168)
        || (o[0] == 192 && o[1] == 0 && (o[2] == 0 || o[2] == 2))
        || (o[0] == 198 && o[1] & 0xFE == 18) // 198.18.0.0/15 (teste de rede)
        || (o[0] == 198 && o[1] == 51 && o[2] == 100)
        || (o[0] == 203 && o[1] == 0 && o[2] == 113))
}

fn v6_publico(a: Ipv6Addr) -> bool {
    let s = a.segments();
    // a internet pública é 2000::/3; o resto (loopback, ULA, link-local, multicast, NAT64, ::a.b.c.d) fica de fora
    if s[0] & 0xE000 != 0x2000 || (s[0] == 0x2001 && (s[1] == 0 || s[1] == 0x0db8)) {
        return false;
    }
    // 6to4 carrega um IPv4 nos bits 16..48
    if s[0] == 0x2002 {
        return v4_publico(Ipv4Addr::new((s[1] >> 8) as u8, s[1] as u8, (s[2] >> 8) as u8, s[2] as u8));
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aceita_https_publico() {
        assert_eq!(host_permitido("https://example.com/a?b=c").as_deref(), Some("example.com"));
        assert_eq!(host_permitido("HTTPS://Example.COM:443/x").as_deref(), Some("example.com"));
        assert_eq!(host_permitido("https://g1.globo.com").as_deref(), Some("g1.globo.com"));
        assert_eq!(host_permitido("https://xn--bcher-kva.example/").as_deref(), Some("xn--bcher-kva.example"));
    }

    #[test]
    fn recusa_o_que_nao_e_https_publico() {
        for u in [
            "",
            "http://example.com/",
            "file:///C:/Windows/win.ini",
            "ftp://example.com/",
            "https:///",
            "https://",
            "https://user@example.com/",
            "https://example.com@127.0.0.1/",
            "https://example.com:8443/",
            "https://example.com:/",
            "https://127.0.0.1/",
            "https://[::1]/",
            "https://169.254.169.254/latest/meta-data/",
            "https://localhost/",
            "https://a.localhost/",
            "https://intranet/",
            "https://2130706433/",
            "https://0x7f.0x0.0x0.0x1/",
            "https://127.1/",
            "https://example.com./",
            "https://exa mple.com/",
            "https://example.com\\@127.0.0.1/",
            "https://-bad.example/",
            "https://ex..ample.com/",
            "https://exämple.com/",
        ] {
            assert_eq!(host_permitido(u), None, "{u}");
        }
    }

    fn ip(s: &str) -> IpAddr {
        s.parse().unwrap()
    }

    #[test]
    fn recusa_enderecos_privados() {
        for a in [
            "0.0.0.0", "10.1.2.3", "127.0.0.1", "169.254.169.254", "172.16.0.1", "172.31.255.255", "192.168.1.1",
            "100.64.0.1", "100.127.255.255", "224.0.0.1", "255.255.255.255", "192.0.2.1", "198.18.0.1", "198.51.100.1",
            "203.0.113.1", "::", "::1", "fd00::1", "fc00::1", "fe80::1", "ff02::1", "2001:db8::1", "2001::1",
            "::ffff:127.0.0.1", "::ffff:10.0.0.1", "::ffff:169.254.169.254", "64:ff9b::7f00:1", "2002:7f00:1::1",
            "2002:0a00:1::1",
        ] {
            assert!(!ip_publica(ip(a)), "{a}");
        }
    }

    #[test]
    fn aceita_enderecos_publicos() {
        for a in ["93.184.216.34", "8.8.8.8", "172.32.0.1", "100.128.0.1", "2606:2800:220:1:248:1893:25c8:1946", "::ffff:8.8.8.8"] {
            assert!(ip_publica(ip(a)), "{a}");
        }
    }
}
