use anyhow::{Context, Result};
use curve25519_dalek::montgomery::MontgomeryPoint;
use snow::params::{CipherChoice, DHChoice, HashChoice};
use snow::resolvers::{CryptoResolver, RingResolver};
use snow::types::{Cipher, Dh, Hash, Random};
use snow::{Builder, Error};
use subtle::ConstantTimeEq;
use zeroize::{Zeroize, ZeroizeOnDrop};

pub(super) fn builder<'a>() -> Result<Builder<'a>> {
    let params = "Noise_XX_25519_AESGCM_SHA256"
        .parse()
        .context("Invalid Muse Noise parameter set")?;
    Ok(Builder::with_resolver(params, Box::new(MuseResolver)))
}

// Snow's RingResolver provides SHA-256, AES-GCM and random bytes. It leaves
// X25519 to us, so we can use the patched Dalek release directly.
struct MuseResolver;

impl CryptoResolver for MuseResolver {
    fn resolve_rng(&self) -> Option<Box<dyn Random>> {
        RingResolver.resolve_rng()
    }

    fn resolve_dh(&self, choice: &DHChoice) -> Option<Box<dyn Dh>> {
        match choice {
            DHChoice::Curve25519 => Some(Box::<X25519>::default()),
            _ => None,
        }
    }

    fn resolve_hash(&self, choice: &HashChoice) -> Option<Box<dyn Hash>> {
        RingResolver.resolve_hash(choice)
    }

    fn resolve_cipher(&self, choice: &CipherChoice) -> Option<Box<dyn Cipher>> {
        RingResolver.resolve_cipher(choice)
    }
}

#[derive(Default, ZeroizeOnDrop)]
struct X25519 {
    private: [u8; 32],
    public: [u8; 32],
}

impl Dh for X25519 {
    fn name(&self) -> &'static str {
        "25519"
    }

    fn pub_len(&self) -> usize {
        self.public.len()
    }

    fn priv_len(&self) -> usize {
        self.private.len()
    }

    fn set(&mut self, private: &[u8]) {
        self.private.copy_from_slice(private);
        self.public = MontgomeryPoint::mul_base_clamped(self.private).to_bytes();
    }

    fn generate(&mut self, rng: &mut dyn Random) -> Result<(), Error> {
        rng.try_fill_bytes(&mut self.private)?;
        self.public = MontgomeryPoint::mul_base_clamped(self.private).to_bytes();
        Ok(())
    }

    fn pubkey(&self) -> &[u8] {
        &self.public
    }

    fn privkey(&self) -> &[u8] {
        &self.private
    }

    fn dh(&self, public: &[u8], output: &mut [u8]) -> Result<(), Error> {
        let peer = public.first_chunk::<32>().ok_or(Error::Dh)?;
        let output = output.first_chunk_mut::<32>().ok_or(Error::Dh)?;
        let mut shared = MontgomeryPoint(*peer).mul_clamped(self.private).to_bytes();
        let nonzero = !shared.ct_eq(&[0; 32]);
        output.copy_from_slice(&shared);
        shared.zeroize();
        if bool::from(nonzero) {
            Ok(())
        } else {
            Err(Error::Dh)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn muse_noise_handshake_and_encrypted_round_trip() -> Result<()> {
        let mut initiator = builder()?.local_private_key(&[1; 32])?.build_initiator()?;
        let mut responder = builder()?.local_private_key(&[2; 32])?.build_responder()?;
        let mut wire = [0; 256];
        let mut plaintext = [0; 256];
        let len = initiator.write_message(&[], &mut wire)?;
        responder.read_message(&wire[..len], &mut plaintext)?;
        let len = responder.write_message(&[], &mut wire)?;
        initiator.read_message(&wire[..len], &mut plaintext)?;
        let len = initiator.write_message(&[], &mut wire)?;
        responder.read_message(&wire[..len], &mut plaintext)?;

        let initiator = initiator.into_stateless_transport_mode()?;
        let responder = responder.into_stateless_transport_mode()?;
        let len = initiator.write_message(0, b"muse", &mut wire)?;
        let len = responder.read_message(0, &wire[..len], &mut plaintext)?;
        assert_eq!(&plaintext[..len], b"muse");
        Ok(())
    }
}
