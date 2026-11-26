//! Test support utilities for OtomachiClips.

pub mod mocks {
    /// A helper to generate deterministic dummy data.
    pub fn dummy_data(size: usize) -> Vec<u8> {
        vec![0xAA; size]
    }
}

#[cfg(test)]
mod tests {
    use super::mocks::dummy_data;

    #[test]
    fn test_dummy_data() {
        let data = dummy_data(10);
        assert_eq!(data.len(), 10);
        assert_eq!(data[0], 0xAA);
    }
}
