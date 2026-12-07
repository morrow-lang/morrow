package org.morrowlang;

/** Compilation failed. {@link #diagnosticsJson()} is the compiler's diagnostics document. */
public final class CompileException extends MorrowException {
    private static final long serialVersionUID = 1L;

    private final String diagnosticsJson;
    private final long diagnosticCount;

    CompileException(String diagnosticsJson, long diagnosticCount) {
        super(Status.COMPILE, "compile error: " + diagnosticsJson);
        this.diagnosticsJson = diagnosticsJson;
        this.diagnosticCount = diagnosticCount;
    }

    /** The diagnostics as JSON text, for example {@code {"ok":false,"diagnostics":[...]}}. */
    public String diagnosticsJson() {
        return diagnosticsJson;
    }

    /** The number of diagnostics reported. */
    public long diagnosticCount() {
        return diagnosticCount;
    }
}
