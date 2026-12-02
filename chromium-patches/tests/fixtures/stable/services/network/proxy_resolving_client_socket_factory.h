class COMPONENT_EXPORT(NETWORK_SERVICE) ProxyResolvingClientSocketFactory {
 public:
  // Constructs a ProxyResolvingClientSocketFactory. This factory shares
  // network session params with |request_context|, but keeps separate socket
  // pools by instantiating and owning a separate |network_session_|.
  explicit ProxyResolvingClientSocketFactory(
      net::URLRequestContext* request_context);

  ProxyResolvingClientSocketFactory(const ProxyResolvingClientSocketFactory&) =
      delete;
  ProxyResolvingClientSocketFactory& operator=(
      const ProxyResolvingClientSocketFactory&) = delete;


      bool use_tls);

 private:
  std::unique_ptr<net::HttpNetworkSession> network_session_;
  std::unique_ptr<net::CommonConnectJobParams> common_connect_job_params_;
  raw_ptr<net::URLRequestContext> request_context_;
  std::unique_ptr<net::ConnectJobFactory> connect_job_factory_ =
      std::make_unique<net::ConnectJobFactory>();
};

}  // namespace network

