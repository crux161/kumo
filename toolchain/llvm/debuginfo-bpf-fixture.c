//J961_r27_001
// SH9-d9: a host-built BPF object carrying .BTF and .BTF.ext line info, read natively by BTF. — TEAL
struct kumo_pair {
    int left;
    int right;
};

__attribute__((section("kumo"), used)) int kumo_bpf(struct kumo_pair *pair) {
    return pair->left + pair->right; /* line 9 */
}
