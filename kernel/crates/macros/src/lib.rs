use proc_macro::TokenStream;
use syn::{ItemFn, ItemStatic, StaticMutability, parse_macro_input};

/// An attribute macro that places the annotated function in the `.init.text`
/// section. After the kernel initialization, the `.init.text` section will
/// be discarded, freeing up the memory used by the initialization code.
///
/// # Safety
/// The function annotated with this attribute must not be called after the
/// initialization of the kernel, since the code will be discarded after
/// initialization.
#[proc_macro_attribute]
pub fn init(_: TokenStream, item: TokenStream) -> TokenStream {
    let mut input_fn = parse_macro_input!(item as ItemFn);

    if input_fn.sig.asyncness.is_some() {
        panic!("The #[init] attribute cannot be applied to async functions");
    }

    if input_fn.sig.unsafety.is_none() {
        panic!("The #[init] attribute cannot be applied to safe functions");
    }

    let section = syn::parse_quote!(#[unsafe(link_section = ".init.text")]);
    input_fn.attrs.push(section);
    TokenStream::from(quote::quote!(#input_fn))
}

/// An attribute macro that places the annotated static variable in the
/// `.init.data` section. After the kernel initialization, the `.init.data`
/// section will be discarded, freeing up the memory used by the
/// initialization data.
///
/// # Safety
/// The static variable annotated with this attribute must not be accessed
/// after the initialization of the kernel, since the data will be discarded
/// after initialization and potentially reused for other purposes.
#[proc_macro_attribute]
pub fn initdata(_: TokenStream, item: TokenStream) -> TokenStream {
    let mut var = parse_macro_input!(item as ItemStatic);

    if let StaticMutability::None = var.mutability {
        panic!("The #[initdata] attribute cannot be applied to immutable static variables");
    }

    let section = syn::parse_quote!(#[unsafe(link_section = ".init.data")]);
    var.attrs.push(section);
    TokenStream::from(quote::quote!(#var))
}

/// An attribute macro that turns a static into a per-CPU variable: each CPU
/// has its own copy, accessed with `local()`, and initialized with the
/// initializer of the static when the per-CPU area of the CPU is set up
/// (`arch::percpu::setup_at`).
///
/// The initializer must be a constant expression, and the type must be `Send`
/// (a value can leave the copy of a CPU) and aligned on at most a page: the
/// variable does not compile otherwise.
#[proc_macro_attribute]
pub fn per_cpu(_: TokenStream, item: TokenStream) -> TokenStream {
    let mut var = parse_macro_input!(item as ItemStatic);

    // Create some identifiers based on the name of the variable
    let name = var.ident.clone();
    let name_ctor_fn = syn::Ident::new(&format!("__init_percpu_{}", name), name.span());
    let name_storage = syn::Ident::new(&format!("__{}_STORAGE", name), name.span());
    let name_ctor = syn::Ident::new(&format!("__{}_CTOR", name), name.span());

    // We will replace the original variable with a new one that is of type
    // `PerCpu<T>` where `T` is the original type of the variable. We also
    // modify the initializer of the variable to initialize it using a
    // constructor function that will be called for each CPU during the
    // initialization of the percpu area.
    let old_type = var.ty.clone();
    let old_init = var.expr.clone();
    let new_type = syn::parse_quote!(crate::arch::percpu::PerCpu<#old_type>);
    let new_init = syn::parse_quote!(
        unsafe {
            crate::arch::percpu::PerCpu::new(&raw const #name_storage)
        }
    );

    *var.expr = new_init;
    *var.ty = new_type;

    TokenStream::from(quote::quote!(
        /// Reserve some space in the percpu section for the variable. We will
        /// not use this directly, but it will be used to calculate the offset
        /// of the variable within the percpu section and by extension, within
        /// the percpu area of each CPU.
        #[unsafe(link_section = ".data.percpu")]
        static #name_storage: crate::arch::percpu::PerCpuStorage<#old_type>
            = unsafe { crate::arch::percpu::PerCpuStorage::new() };

        /// Register a constructor function that will be called for each CPU
        /// during initialization. This will be discarded after initialization
        /// since no CPU core can be added or removed after initialization of
        /// the kernel.
        ///
        /// We must make sure that the constructor function will not be removed
        /// by the linker, since it is not called directly by any code by
        /// adding the `#[used]` attribute
        #[used]
        #[unsafe(link_section = ".percpu.ctors")]
        static mut #name_ctor: fn() = #name_ctor_fn;

        /// The constructor function that will be called for each CPU during
        /// initialization. This function will calculate the offset of the
        /// variable within the percpu section and initialize it for each CPU
        /// using the expression that was originally used to initialize the
        /// variable.
        ///
        /// The initializer is evaluated at compile time (`const`), like the
        /// one of a static: it cannot read another per-CPU variable, which
        /// may not be constructed yet on this CPU, and the order in which the
        /// constructors run does not matter.
        #[unsafe(link_section = ".init.text")]
        #[allow(non_snake_case)]
        fn #name_ctor_fn() {
            let offset = #name_storage.percpu_offset();
            let ptr = crate::arch::percpu::from_offset::<#old_type>(offset);
            // SAFETY: The constructor runs once on each CPU, when its per-CPU
            // area is set up (`arch::percpu::setup_at`), before any access to
            // the variable. The pointer is in the area of this CPU, which is
            // aligned like the per-CPU section, at the offset of the variable
            // in the section, so it is valid and aligned for the type.
            unsafe { ptr.cast_mut().write(const { #old_init }) };
        }

        #var
    ))
}

/// An attribute macro that declares a test of the kernel, run by the test
/// framework of the kernel (`kernel::test`) in the unit tests and in the
/// integration tests. The test is a function without arguments that panics
/// when it fails:
///
/// ```ignore
/// #[ktest]
/// fn addition_works() {
///     assert_eq!(1 + 1, 2);
/// }
///
/// #[ktest(should_panic(expected = "divide by zero"))]
/// fn division_by_zero_panics() {
///     let _ = core::hint::black_box(1) / core::hint::black_box(0);
/// }
/// ```
///
/// The attribute accepts these options, separated by commas:
/// - `should_panic`: the test passes only if it panics.
/// - `should_panic(expected = "...")`: the test passes only if it panics with a
///   message that contains the given text.
/// - `ignore`: the test is compiled but not run.
/// - `fresh_boot`: the test is run alone, in a kernel booted only for it.
/// - `smp`: the other CPUs keep running while the test runs. Without it, they
///   are parked (see `kernel::test::exclusive`).
/// - `timeout = <seconds>`: the time after which the test is considered stuck
///   (see `kernel::test::DEFAULT_TIMEOUT`), multiplied on a slow machine by the
///   factor of `ktest.time_scale` (see `kernel::test::scaled`).
///
/// The macro keeps the function as is and registers a `kernel::test::Test`
/// describing it with the `#[test_case]` attribute of the unstable
/// `custom_test_frameworks` feature, which collects the tests of the crate.
///
/// # Panics
/// Panics (at compile time) if the attribute has an unknown option, or if the
/// function has arguments.
#[proc_macro_attribute]
pub fn ktest(attr: TokenStream, item: TokenStream) -> TokenStream {
    let function = parse_macro_input!(item as ItemFn);
    let options = match KtestOptions::parse(attr) {
        Ok(options) => options,
        Err(error) => return error.to_compile_error().into(),
    };

    if !function.sig.inputs.is_empty() {
        return syn::Error::new_spanned(&function.sig.inputs, "a test cannot have arguments")
            .to_compile_error()
            .into();
    }

    let should_panic = match options.should_panic {
        None => quote::quote!(::kernel::test::ShouldPanic::No),
        Some(None) => quote::quote!(::kernel::test::ShouldPanic::Yes),
        Some(Some(expected)) => quote::quote!(::kernel::test::ShouldPanic::WithMessage(#expected)),
    };
    let ignore = options.ignore;
    let fresh_boot = options.fresh_boot;
    let smp = options.smp;
    let timeout = match options.timeout {
        Some(seconds) => quote::quote!(::kernel::time::duration::Duration::from_secs(#seconds)),
        None => quote::quote!(::kernel::test::DEFAULT_TIMEOUT),
    };

    // The test is described by a static, registered with `#[test_case]`. It
    // refers to the kernel as `::kernel`, which the kernel crate itself also
    // defines for its unit tests (`extern crate self as kernel`).
    let name = &function.sig.ident;
    let descriptor = syn::Ident::new(&format!("__KTEST_{}", name), name.span());
    TokenStream::from(quote::quote!(
        #function

        #[test_case]
        #[allow(non_upper_case_globals)]
        static #descriptor: ::kernel::test::Test = ::kernel::test::Test {
            name: concat!(module_path!(), "::", stringify!(#name)),
            function: #name,
            should_panic: #should_panic,
            ignore: #ignore,
            fresh_boot: #fresh_boot,
            timeout: #timeout,
            smp: #smp,
        };
    ))
}

/// The options of the `#[ktest]` attribute.
#[derive(Default)]
struct KtestOptions {
    /// `None` without `should_panic`, `Some(None)` with `should_panic`, and
    /// `Some(Some(text))` with `should_panic(expected = "text")`.
    should_panic: Option<Option<syn::LitStr>>,
    ignore: bool,
    fresh_boot: bool,
    smp: bool,
    timeout: Option<syn::LitInt>,
}

impl KtestOptions {
    fn parse(attr: TokenStream) -> syn::Result<Self> {
        use syn::parse::Parser;
        let metas = syn::punctuated::Punctuated::<syn::Meta, syn::Token![,]>::parse_terminated
            .parse(attr)?;
        let mut options = Self::default();
        for meta in metas {
            let path = meta.path();
            let duplicated = || syn::Error::new_spanned(path, "duplicated option");
            if path.is_ident("should_panic") {
                if options.should_panic.is_some() {
                    return Err(duplicated());
                }
                options.should_panic = Some(match &meta {
                    syn::Meta::Path(_) => None,
                    syn::Meta::List(list) => {
                        let value: syn::MetaNameValue = list.parse_args()?;
                        if !value.path.is_ident("expected") {
                            return Err(syn::Error::new_spanned(value.path, "expected `expected`"));
                        }
                        match value.value {
                            syn::Expr::Lit(syn::ExprLit {
                                lit: syn::Lit::Str(text),
                                ..
                            }) => Some(text),
                            other => {
                                return Err(syn::Error::new_spanned(other, "expected a string"));
                            }
                        }
                    }
                    syn::Meta::NameValue(_) => {
                        return Err(syn::Error::new_spanned(
                            meta,
                            "expected `should_panic` or `should_panic(expected = \"...\")`",
                        ));
                    }
                });
            } else if path.is_ident("ignore") || path.is_ident("fresh_boot") || path.is_ident("smp")
            {
                let flag = if path.is_ident("ignore") {
                    &mut options.ignore
                } else if path.is_ident("smp") {
                    &mut options.smp
                } else {
                    &mut options.fresh_boot
                };
                if !matches!(meta, syn::Meta::Path(_)) {
                    return Err(syn::Error::new_spanned(meta, "this option takes no value"));
                }
                if *flag {
                    return Err(duplicated());
                }
                *flag = true;
            } else if path.is_ident("timeout") {
                if options.timeout.is_some() {
                    return Err(duplicated());
                }
                match meta {
                    syn::Meta::NameValue(syn::MetaNameValue {
                        value:
                            syn::Expr::Lit(syn::ExprLit {
                                lit: syn::Lit::Int(seconds),
                                ..
                            }),
                        ..
                    }) if seconds.base10_parse::<u64>().is_ok_and(|s| s > 0) => {
                        options.timeout = Some(seconds);
                    }
                    other => {
                        return Err(syn::Error::new_spanned(
                            other,
                            "expected `timeout = <seconds>`, with a positive number of seconds",
                        ));
                    }
                }
            } else {
                return Err(syn::Error::new_spanned(
                    path,
                    "expected `should_panic`, `ignore`, `fresh_boot`, `smp` or `timeout`",
                ));
            }
        }
        Ok(options)
    }
}
