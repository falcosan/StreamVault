use super::os;
use super::widget::Signer;
use crate::deploy::{Session, create, parent, read, remove, replace_dir, say, secret, write};
use crate::folders;
use getrandom::SysRng;
use p12_keystore::{
    Certificate as Stored, KeyStore, KeyStoreEntry, Pkcs12ImportPolicy, PrivateKey, PrivateKeyChain,
};
use percent_encoding::percent_decode_str;
use reqwest::multipart::{Form, Part};
use rsa::PrivateKey as RsaPrivateKey;
use rsa::pkcs1v15::{Signature, SigningKey};
use rsa::pkcs8::EncodePrivateKey;
use rsa::sha2::Sha512;
use serde_json::Value;
use std::error::Error;
use std::net::Ipv4Addr;
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::time::timeout;
use x509_cert::attr::AttributeTypeAndValue;
use x509_cert::builder::Builder;
use x509_cert::der::asn1::{Any, Ia5String, Ia5StringRef, Utf8StringRef};
use x509_cert::der::oid::db::{rfc3280::EMAIL_ADDRESS, rfc4519::CN};
use x509_cert::der::pem::LineEnding;
use x509_cert::der::referenced::OwnedToRef;
use x509_cert::der::{DecodePem, Encode, EncodePem};
use x509_cert::ext::pkix::name::GeneralName;
use x509_cert::ext::pkix::{SubjectAltName, SubjectKeyIdentifier};
use x509_cert::name::{Name, RdnSequence, RelativeDistinguishedName};
use x509_cert::request::RequestBuilder;
use x509_cert::spki::SubjectPublicKeyInfoOwned;

const LOGIN_PORT: u16 = 4794;
const LOGIN: &str = "https://account.samsung.com/mobile/account/check.do?serviceID=v285zxnl3h&actionID=StartOAuth2&accessToken=Y&redirect_uri=http://localhost:4794/signin/callback";
const ISSUER: &str = "https://svdca.samsungqbe.com/apis/v3";
const SIGNED_IN: &str = "Signed in: go back to the terminal.";
const REQUEST_TIMEOUT: Duration = Duration::from_secs(5);
const ISSUE_TIMEOUT: Duration = Duration::from_secs(60);
const MAX_REQUEST: usize = 1 << 16;
const LEGACY: &str = "SamsungCertificate";
const KEY_ALIAS: &str = "UserCertificate";
const KEY_BITS: usize = 2048;
const AUTHOR_CA: &str = include_str!("../../../../resources/tv/tizen/vd_tizen_dev_author_ca.cer");
const DISTRIBUTOR_CA: &str =
    include_str!("../../../../resources/tv/tizen/vd_tizen_dev_public2.crt");
const DISTRIBUTION: [(&str, &str); 2] = [
    ("privilege_level", "Public"),
    ("developer_type", "Individual"),
];

pub struct Signers {
    pub author: Signer,
    pub distributor: Signer,
}

pub struct Certificate {
    duid: String,
    dir: PathBuf,
}

impl Certificate {
    pub fn of(duid: &str) -> Result<Self, String> {
        if duid.is_empty() || !duid.bytes().all(|b| b.is_ascii_alphanumeric()) {
            return Err(format!("The TV sent an unusable device id: {duid:?}"));
        }
        let dir = folders::local_dir().join("tv").join("tizen").join(duid);
        let legacy = dirs::home_dir().unwrap_or_default().join(LEGACY);
        adopt(&legacy, &format!("streamvault-{duid}"), &dir)?;
        Ok(Self {
            duid: duid.to_owned(),
            dir,
        })
    }

    pub fn load(&self) -> Result<Option<Signers>, String> {
        let store = |name: &str| {
            let path = self.dir.join(name);
            std::fs::read(&path)
                .map_err(|e| (e.kind(), format!("Cannot read {}: {e}", path.display())))
        };
        let author = match store("author.p12") {
            Err((std::io::ErrorKind::NotFound, _)) => return Ok(None),
            author => author.map_err(|(_, e)| e),
        };
        let password = read(&self.dir.join("password"));
        let unlock = |store: Result<Vec<u8>, String>| {
            store
                .and_then(|store| signer(&store, password.as_ref().map_err(Clone::clone)?))
                .map_err(|e| format!("{e}\n  Delete {} to make a new one.", self.dir.display()))
        };
        Ok(Some(Signers {
            author: unlock(author)?,
            distributor: unlock(store("distributor.p12").map_err(|(_, e)| e))?,
        }))
    }

    pub async fn create(
        &self,
        session: &Session,
        previous: Option<&Signers>,
    ) -> Result<Signers, String> {
        say(format!(
            "Sign in to your Samsung account in the browser: Samsung issues the certificate for this TV ({}).",
            self.duid
        ));
        let login = sign_in().await?;
        let field = |key: &str| login[key].as_str().unwrap_or_default().to_owned();
        let (token, user, email) = (
            field("access_token"),
            field("userId"),
            field("inputEmailID"),
        );
        if token.is_empty() || user.is_empty() {
            return Err("The Samsung sign-in returned no access token.".to_owned());
        }
        let samsung = Issuer {
            session,
            token: &token,
            user: &user,
        };
        let author_key = author_key(previous)?;
        let author = samsung
            .issue("authors", &request(&author_key, "StreamVault", None)?, &[])
            .await?;
        let distributor_key = generate()?;
        let distributor = Some((email.as_str(), self.duid.as_str()));
        let distributor = samsung
            .issue(
                "distributors",
                &request(&distributor_key, "TizenSDK", distributor)?,
                &DISTRIBUTION,
            )
            .await?;
        let password = secret()?;
        let author = [der(&author)?, der(AUTHOR_CA)?];
        let distributor = [der(&distributor)?, der(DISTRIBUTOR_CA)?];
        let files = [
            ("author.p12", store(&author_key, &author, &password)?),
            (
                "distributor.p12",
                store(&distributor_key, &distributor, &password)?,
            ),
            ("password", password.into_bytes()),
        ];
        replace_dir(&self.dir, |staged| {
            create(staged)?;
            os::private(staged)?;
            for (name, data) in files {
                write(&staged.join(name), data)?;
            }
            Ok(())
        })?;
        self.load()?
            .ok_or_else(|| format!("{} holds no certificate.", self.dir.display()))
    }
}

fn adopt(legacy: &Path, name: &str, dir: &Path) -> Result<(), String> {
    let old = legacy.join(name);
    if dir.exists() || !old.is_dir() {
        return Ok(());
    }
    parent(dir)?;
    std::fs::rename(&old, dir)
        .map_err(|e| format!("Cannot move {} to {}: {e}", old.display(), dir.display()))?;
    if std::fs::read_dir(legacy).is_ok_and(|mut entries| entries.next().is_none()) {
        remove(legacy);
    }
    Ok(())
}

fn author_key(previous: Option<&Signers>) -> Result<RsaPrivateKey, String> {
    previous.map_or_else(generate, |signers| Ok(signers.author.key().clone()))
}

fn generate() -> Result<RsaPrivateKey, String> {
    RsaPrivateKey::new(&mut SysRng, KEY_BITS).map_err(|e| e.to_string())
}

fn request(
    key: &RsaPrivateKey,
    name: &str,
    distributor: Option<(&str, &str)>,
) -> Result<String, String> {
    let build = || -> Result<String, Box<dyn Error>> {
        let mut subject = vec![AttributeTypeAndValue {
            oid: CN,
            value: Any::encode_from(&Utf8StringRef::new(name)?)?,
        }];
        if let Some((email, _)) = distributor {
            subject.push(AttributeTypeAndValue {
                oid: EMAIL_ADDRESS,
                value: Any::encode_from(&Ia5StringRef::new(email)?)?,
            });
        }
        let subject = subject
            .into_iter()
            .map(|attribute| RelativeDistinguishedName::try_from(vec![attribute]))
            .collect::<Result<Vec<_>, _>>()?;
        let signer = SigningKey::<Sha512>::new(key.clone());
        let subject = Name::hazmat_from_rdn_sequence(RdnSequence::from(subject));
        let mut builder = RequestBuilder::new(subject)?;
        if let Some((_, duid)) = distributor {
            let names = [
                "URN:tizen:packageid=".to_owned(),
                format!("URN:tizen:deviceid={duid}"),
            ]
            .iter()
            .map(|uri| Ia5String::new(uri).map(GeneralName::UniformResourceIdentifier))
            .collect::<Result<_, _>>()?;
            builder.add_extension(&SubjectAltName(names))?;
        }
        let public = SubjectPublicKeyInfoOwned::from_key(&key.to_public_key())?;
        builder.add_extension(&SubjectKeyIdentifier::try_from(public.owned_to_ref())?)?;
        Ok(builder
            .build::<_, Signature>(&signer)?
            .to_pem(LineEnding::LF)?)
    };
    build().map_err(|e| format!("The certificate request failed: {e}"))
}

fn store(key: &RsaPrivateKey, chain: &[Vec<u8>], password: &str) -> Result<Vec<u8>, String> {
    let chain = chain
        .iter()
        .map(|der| Stored::from_der(der).map_err(|e| e.to_string()))
        .collect::<Result<Vec<_>, _>>()?;
    let key = key.to_pkcs8_der().map_err(|e| e.to_string())?;
    let key = PrivateKey::from_der(key.as_bytes()).map_err(|e| e.to_string())?;
    let mut keys = KeyStore::new();
    keys.add_entry(
        KEY_ALIAS,
        KeyStoreEntry::PrivateKeyChain(PrivateKeyChain::new(KEY_ALIAS, key, chain)),
    );
    keys.writer(password).write().map_err(|e| e.to_string())
}

fn signer(store: &[u8], password: &str) -> Result<Signer, String> {
    let keys = KeyStore::from_pkcs12(store, password, Pkcs12ImportPolicy::Strict)
        .map_err(|e| format!("The Samsung certificate cannot be read: {e}"))?;
    let (_, chain) = keys
        .private_key_chain()
        .ok_or("The Samsung certificate has no key.")?;
    Signer::new(
        chain.key().as_der(),
        chain
            .certs()
            .iter()
            .map(|cert| cert.as_der().to_vec())
            .collect(),
    )
}

fn der(pem: &str) -> Result<Vec<u8>, String> {
    x509_cert::Certificate::from_pem(pem)
        .and_then(|certificate| certificate.to_der())
        .map_err(|e| {
            format!(
                "Samsung answered without a certificate ({e}): {}",
                preview(pem)
            )
        })
}

fn preview(text: &str) -> String {
    text.chars().take(300).collect()
}

struct Issuer<'a> {
    session: &'a Session,
    token: &'a str,
    user: &'a str,
}

impl Issuer<'_> {
    async fn issue(
        &self,
        endpoint: &str,
        csr: &str,
        fields: &[(&'static str, &'static str)],
    ) -> Result<String, String> {
        let part = Part::bytes(csr.as_bytes().to_vec())
            .file_name(format!("{endpoint}.csr"))
            .mime_str("application/octet-stream")
            .map_err(|e| e.to_string())?;
        let mut form = Form::new()
            .text("access_token", self.token.to_owned())
            .text("user_id", self.user.to_owned())
            .text("platform", "VD")
            .part("csr", part);
        for (key, value) in fields {
            form = form.text(*key, *value);
        }
        let response = self
            .session
            .http
            .post(format!("{ISSUER}/{endpoint}"))
            .multipart(form)
            .timeout(ISSUE_TIMEOUT)
            .send()
            .await
            .map_err(|e| format!("Samsung cannot be reached: {e}"))?;
        let status = response.status();
        let text = response.text().await.map_err(|e| e.to_string())?;
        if status == reqwest::StatusCode::OK {
            return Ok(text);
        }
        let reason = serde_json::from_str::<Value>(&text)
            .ok()
            .and_then(|answer| answer["error"]["description"].as_str().map(str::to_owned))
            .unwrap_or_else(|| preview(&text));
        Err(format!("Samsung refused the certificate: {reason}"))
    }
}

async fn sign_in() -> Result<Value, String> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, LOGIN_PORT))
        .await
        .map_err(|_| format!("Port {LOGIN_PORT} is in use; free it and run this again."))?;
    os::open(LOGIN)?;
    let reply = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{SIGNED_IN}",
        SIGNED_IN.len()
    );
    loop {
        let Ok((mut stream, _)) = listener.accept().await else {
            continue;
        };
        let Ok(Some((line, body))) = timeout(REQUEST_TIMEOUT, read_request(&mut stream)).await
        else {
            continue;
        };
        if stream.write_all(reply.as_bytes()).await.is_err() {
            say("The browser did not get the sign-in confirmation.");
        }
        if let Some(code) = login_code(&line, &body) {
            return serde_json::from_str(&code)
                .map_err(|e| format!("The Samsung sign-in answer is not valid: {e}"));
        }
    }
}

async fn read_request(stream: &mut TcpStream) -> Option<(String, String)> {
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    reader.read_line(&mut line).await.ok()?;
    let mut length = 0;
    loop {
        let mut header = String::new();
        if reader.read_line(&mut header).await.ok()? == 0 || header.trim().is_empty() {
            break;
        }
        if let Some((name, value)) = header.split_once(':')
            && name.eq_ignore_ascii_case("content-length")
        {
            length = value.trim().parse().ok().filter(|n| *n <= MAX_REQUEST)?;
        }
    }
    let mut body = vec![0; length];
    reader.read_exact(&mut body).await.ok()?;
    Some((
        line.trim_end().to_owned(),
        String::from_utf8_lossy(&body).into_owned(),
    ))
}

fn login_code(line: &str, body: &str) -> Option<String> {
    let source = if line.starts_with("GET ") { line } else { body };
    let code = source
        .split(['?', '&', ' '])
        .find_map(|part| part.strip_prefix("code="))?;
    percent_decode_str(&code.replace('+', " "))
        .decode_utf8()
        .ok()
        .map(Into::into)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::check::scratch_dir;
    use p12_keystore::{EncryptionAlgorithm, MacAlgorithm};
    use rsa::pkcs1v15::VerifyingKey;
    use rsa::signature::Verifier;
    use std::sync::LazyLock;
    use x509_cert::builder::CertificateBuilder;
    use x509_cert::builder::profile::devid::DevId;
    use x509_cert::der::Decode;
    use x509_cert::der::oid::db::rfc5912::SHA_512_WITH_RSA_ENCRYPTION;
    use x509_cert::request::CertReq;
    use x509_cert::serial_number::SerialNumber;
    use x509_cert::time::Validity;

    const CODE: &str = "%7B%22access_token%22%3A%22abc%22%2C%22userId%22%3A%22u1%22%2C%22inputEmailID%22%3A%22a%2Bb%40c.d%22%7D";
    const LOGIN_JSON: &str = r#"{"access_token":"abc","userId":"u1","inputEmailID":"a+b@c.d"}"#;

    static KEY: LazyLock<RsaPrivateKey> = LazyLock::new(|| generate().unwrap());

    fn issued_by(authority: &str) -> Vec<u8> {
        let authority = x509_cert::Certificate::from_der(&der(authority).unwrap()).unwrap();
        let profile = DevId::new(
            authority.tbs_certificate().subject().clone(),
            "CN=StreamVault".parse::<Name>().unwrap(),
            None,
        )
        .unwrap();
        let signer = SigningKey::<Sha512>::new(KEY.clone());
        let public = SubjectPublicKeyInfoOwned::from_key(&KEY.to_public_key()).unwrap();
        CertificateBuilder::new(
            profile,
            SerialNumber::from(1u32),
            Validity::from_now(Duration::from_secs(60)).unwrap(),
            public,
        )
        .unwrap()
        .build::<_, Signature>(&signer)
        .unwrap()
        .to_der()
        .unwrap()
    }

    #[tokio::test]
    async fn a_request_claiming_an_absurd_length_is_dropped() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut client = TcpStream::connect(listener.local_addr().unwrap())
            .await
            .unwrap();
        client
            .write_all(b"POST / HTTP/1.1\r\ncontent-length: 18446744073709551615\r\n\r\n")
            .await
            .unwrap();
        let (mut server, _) = listener.accept().await.unwrap();
        assert_eq!(read_request(&mut server).await, None);
    }

    #[test]
    fn only_a_plain_device_id_names_a_certificate_folder() {
        for duid in ["", "..", "../7XCI", "/Users/x", "7XCI 7KNS", "7XCI\n"] {
            assert!(Certificate::of(duid).is_err(), "{duid:?}");
        }
    }

    #[test]
    fn an_incomplete_certificate_folder_stops_the_install_and_stays() {
        let dir = scratch_dir("certificate_incomplete");
        let certificate = Certificate {
            duid: "7XCI".to_owned(),
            dir: dir.clone(),
        };
        assert!(matches!(certificate.load(), Ok(None)));
        write(&dir.join("author.p12"), "").unwrap();
        write(&dir.join("distributor.p12"), "").unwrap();
        let error = certificate.load().err().unwrap();
        assert!(
            error.contains("password") && error.contains("Delete"),
            "{error}"
        );
        assert!(dir.join("author.p12").exists());
        remove(&dir);
    }

    #[test]
    fn a_certificate_made_by_an_earlier_version_moves_to_the_hidden_folder() {
        let home = scratch_dir("certificate_adopt");
        let (legacy, dir) = (home.join(LEGACY), home.join("StreamVault/tv/tizen/7XCI"));
        write(&legacy.join("streamvault-7XCI/password"), "old").unwrap();
        adopt(&legacy, "streamvault-7XCI", &dir).unwrap();
        assert_eq!(read(&dir.join("password")).unwrap(), "old");
        assert!(!legacy.exists());
        write(&legacy.join("streamvault-7XCI/password"), "older").unwrap();
        write(&legacy.join("other/author.p12"), "").unwrap();
        adopt(&legacy, "streamvault-7XCI", &dir).unwrap();
        assert_eq!(read(&dir.join("password")).unwrap(), "old");
        adopt(&legacy, "streamvault-NONE", &home.join("none")).unwrap();
        assert!(!home.join("none").exists() && legacy.join("other").exists());
        remove(&home);
    }

    #[test]
    fn the_sign_in_code_comes_from_the_form_or_the_address() {
        let posted = login_code(
            "POST /signin/callback HTTP/1.1",
            &format!("state=x&code={CODE}"),
        );
        assert_eq!(posted.as_deref(), Some(LOGIN_JSON));
        let linked = login_code(
            &format!("GET /signin/callback?code={CODE}&state=x HTTP/1.1"),
            "",
        );
        assert_eq!(linked.as_deref(), Some(LOGIN_JSON));
        assert_eq!(login_code("GET /favicon.ico HTTP/1.1", ""), None);
        assert_eq!(login_code("POST / HTTP/1.1", "xcode=1"), None);
    }

    #[tokio::test]
    async fn a_posted_sign_in_is_read_whole() {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let address = listener.local_addr().unwrap();
        let body = format!("code={CODE}");
        let client = tokio::spawn(async move {
            let mut stream = TcpStream::connect(address).await.unwrap();
            let request = format!(
                "POST /signin/callback HTTP/1.1\r\nHost: localhost\r\ncontent-length: {}\r\n\r\n{body}",
                body.len()
            );
            stream.write_all(request.as_bytes()).await.unwrap();
        });
        let (mut stream, _) = listener.accept().await.unwrap();
        let (line, body) = read_request(&mut stream).await.unwrap();
        client.await.unwrap();
        assert_eq!(line, "POST /signin/callback HTTP/1.1");
        assert_eq!(login_code(&line, &body).as_deref(), Some(LOGIN_JSON));
    }

    fn decoded(csr: &str) -> String {
        let csr = CertReq::from_pem(csr).unwrap();
        let signature = Signature::try_from(csr.signature.raw_bytes()).unwrap();
        VerifyingKey::<Sha512>::new(KEY.to_public_key())
            .verify(&csr.info.to_der().unwrap(), &signature)
            .unwrap();
        assert_eq!(csr.algorithm.oid, SHA_512_WITH_RSA_ENCRYPTION);
        String::from_utf8_lossy(&csr.to_der().unwrap()).into_owned()
    }

    #[test]
    fn only_the_distributor_request_names_the_account_and_the_tv() {
        let distributor = decoded(&request(&KEY, "TizenSDK", Some(("a+b@c.d", "7XCI"))).unwrap());
        for part in [
            "TizenSDK",
            "a+b@c.d",
            "URN:tizen:packageid=",
            "URN:tizen:deviceid=7XCI",
        ] {
            assert!(distributor.contains(part), "{part}");
        }
        let author = decoded(&request(&KEY, "StreamVault", None).unwrap());
        assert!(author.contains("StreamVault") && !author.contains("URN:tizen"));
    }

    #[test]
    fn only_a_certificate_counts_as_samsungs_answer() {
        assert!(der(AUTHOR_CA).is_ok() && der(DISTRIBUTOR_CA).is_ok());
        let refusal = der("{\"error\":1}").unwrap_err();
        assert!(refusal.starts_with("Samsung answered without a certificate"));
        assert!(refusal.ends_with("{\"error\":1}"));
    }

    #[test]
    fn a_store_gives_back_its_signer_with_the_samsung_chain() {
        let chain = [issued_by(AUTHOR_CA), der(AUTHOR_CA).unwrap()];
        let written = store(&KEY, &chain, "secret").unwrap();
        let loaded = signer(&written, "secret").unwrap();
        assert_eq!((&loaded.chain[..], loaded.key()), (&chain[..], &*KEY));
        assert!(signer(&written, "wrong").is_err());
    }

    #[test]
    fn a_renewed_certificate_keeps_the_author_key() {
        let chain = [issued_by(AUTHOR_CA), der(AUTHOR_CA).unwrap()];
        let author = signer(&store(&KEY, &chain, "secret").unwrap(), "secret").unwrap();
        let distributor = signer(&store(&KEY, &chain, "secret").unwrap(), "secret").unwrap();
        let previous = Signers {
            author,
            distributor,
        };
        assert_eq!(author_key(Some(&previous)).unwrap(), *KEY);
    }

    #[test]
    fn stores_from_the_old_java_keytool_still_load() {
        let leaf = issued_by(DISTRIBUTOR_CA);
        let key = KEY.to_pkcs8_der().unwrap();
        let chain = PrivateKeyChain::new(
            "Time 1",
            PrivateKey::from_der(key.as_bytes()).unwrap(),
            [Stored::from_der(&leaf).unwrap()],
        );
        let mut keys = KeyStore::new();
        keys.add_entry(KEY_ALIAS, KeyStoreEntry::PrivateKeyChain(chain));
        for algorithm in [
            EncryptionAlgorithm::PbeWithShaAnd3KeyTripleDesCbc,
            EncryptionAlgorithm::PbeWithShaAnd40BitRc4Cbc,
        ] {
            let legacy = keys
                .writer("secret")
                .encryption_algorithm(algorithm)
                .mac_algorithm(MacAlgorithm::HmacSha1)
                .write()
                .unwrap();
            assert_eq!(
                signer(&legacy, "secret").unwrap().chain,
                std::slice::from_ref(&leaf)
            );
        }
    }
}
