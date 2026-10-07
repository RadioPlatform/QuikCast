use crate::error::Error;
use serde::Serialize;
use std::net::{IpAddr, SocketAddr};

#[derive(Clone, Default, Serialize)]
pub(crate) struct ConnectionInfo {
    pub remote_address: Option<SocketAddr>,
    pub client_ip: Option<IpAddr>,
    pub user_agent: Option<String>,
}
#[derive(Clone)]
pub(crate) struct Network {
    address: IpAddr,
    prefix: u8,
}
impl Network {
    pub(crate) fn parse(value: &str) -> Result<Self, Error> {
        let (ip, prefix) = value
            .split_once('/')
            .map_or((value, None), |(ip, p)| (ip, Some(p)));
        let address: IpAddr = ip
            .parse()
            .map_err(|_| Error::Configuration("invalid trusted proxy address"))?;
        let bits = if address.is_ipv4() { 32 } else { 128 };
        let prefix = match prefix {
            Some(p) => p
                .parse::<u8>()
                .map_err(|_| Error::Configuration("invalid proxy CIDR"))?,
            None => bits,
        };
        if prefix > bits {
            return Err(Error::Configuration("invalid proxy CIDR prefix"));
        }
        Ok(Self { address, prefix })
    }
    fn contains(&self, ip: IpAddr) -> bool {
        match (self.address, ip) {
            (IpAddr::V4(a), IpAddr::V4(b)) => {
                self.prefix == 0
                    || (u32::from(a) >> (32 - self.prefix)) == (u32::from(b) >> (32 - self.prefix))
            }
            (IpAddr::V6(a), IpAddr::V6(b)) => {
                self.prefix == 0
                    || (u128::from(a) >> (128 - self.prefix))
                        == (u128::from(b) >> (128 - self.prefix))
            }
            _ => false,
        }
    }
}
pub(crate) fn connection(
    peer: SocketAddr,
    headers: &http::HeaderMap,
    trusted: &[Network],
) -> ConnectionInfo {
    let mut client = peer.ip();
    if trusted.iter().any(|n| n.contains(client)) {
        let values = headers.get_all("x-forwarded-for");
        let mut iter = values.iter();
        if let Some(header) = iter.next()
            && iter.next().is_none()
            && header.as_bytes().len() <= 1024
            && let Ok(value) = header.to_str()
        {
            let mut addresses = [peer.ip(); 16];
            let mut count = 0;
            let mut valid = true;
            for part in value.split(',') {
                if count == addresses.len() {
                    valid = false;
                    break;
                }
                match part.trim().parse::<IpAddr>() {
                    Ok(ip) => {
                        addresses[count] = ip;
                        count += 1;
                    }
                    Err(_) => {
                        valid = false;
                        break;
                    }
                }
            }
            if valid {
                // Walk from the transport peer toward the client. Stop at the first untrusted hop.
                for ip in addresses[..count].iter().rev() {
                    if !trusted.iter().any(|n| n.contains(client)) {
                        break;
                    }
                    client = *ip;
                }
            }
        }
    }
    ConnectionInfo {
        remote_address: Some(peer),
        client_ip: Some(client),
        user_agent: headers
            .get("user-agent")
            .and_then(|v| v.to_str().ok())
            .map(|s| s.chars().take(256).collect()),
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn forwarding_contract() -> Result<(), Box<dyn std::error::Error>> {
        let peer = "127.0.0.1:1234".parse()?;
        let trusted = [
            Network::parse("127.0.0.0/8")?,
            Network::parse("10.0.0.0/8")?,
        ];
        let mut headers = http::HeaderMap::new();
        assert_eq!(
            connection(peer, &headers, &trusted).client_ip,
            Some(peer.ip())
        );
        headers.insert("x-forwarded-for", "1.2.3.4, 10.0.0.1".parse()?);
        assert_eq!(
            connection(peer, &headers, &trusted).client_ip,
            Some("1.2.3.4".parse()?)
        );
        assert_eq!(connection(peer, &headers, &[]).client_ip, Some(peer.ip()));
        headers.insert("x-forwarded-for", "9.9.9.9, 2.3.4.5".parse()?);
        assert_eq!(
            connection(peer, &headers, &trusted).client_ip,
            Some("2.3.4.5".parse()?)
        );
        for value in ["1.2.3.4, bad", "", "1.2.3.4:80"] {
            headers.insert("x-forwarded-for", value.parse()?);
            assert_eq!(
                connection(peer, &headers, &trusted).client_ip,
                Some(peer.ip())
            );
        }
        headers.insert("x-forwarded-for", "1.2.3.4".parse()?);
        headers.append("x-forwarded-for", "5.6.7.8".parse()?);
        assert_eq!(
            connection(peer, &headers, &trusted).client_ip,
            Some(peer.ip())
        );
        let v6peer: SocketAddr = "[::1]:1234".parse()?;
        let v6trusted = [Network::parse("::1/128")?];
        headers.clear();
        headers.insert("x-forwarded-for", "2001:db8::1".parse()?);
        assert_eq!(
            connection(v6peer, &headers, &v6trusted).client_ip,
            Some("2001:db8::1".parse()?)
        );
        for value in [
            "1.2.3.4,".to_owned(),
            vec!["1.2.3.4"; 17].join(","),
            "x".repeat(1025),
        ] {
            headers.insert("x-forwarded-for", value.parse()?);
            assert_eq!(
                connection(peer, &headers, &trusted).client_ip,
                Some(peer.ip())
            );
        }
        assert!(Network::parse("::1/129").is_err());
        Ok(())
    }
}
